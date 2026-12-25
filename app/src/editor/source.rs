//! Map YAML events to the original text. A guided edit may replace one scalar or
//! insert one entry. Never serialize the whole document, including its comments,
//! extension blocks, aliases, flow collections and unrelated quoting.
use super::Yaml;
use saphyr_parser::{Event, Marker, Parser, ScalarStyle};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) enum Part {
    Key(String),
    Index(usize),
}
impl From<&str> for Part {
    fn from(key: &str) -> Self {
        Self::Key(key.into())
    }
}
impl Part {
    pub fn key(&self) -> &str {
        match self {
            Self::Key(key) => key,
            Self::Index(_) => "",
        }
    }
}

pub(super) type Path = Vec<Part>;
pub(super) fn at<'a>(mut doc: &'a Yaml, path: &[Part]) -> Option<&'a Yaml> {
    for step in path {
        doc = match step {
            Part::Key(key) => doc.get(key.as_str())?,
            Part::Index(index) => doc.get(*index)?,
        };
    }
    Some(doc)
}

pub(super) fn text(value: &Yaml) -> Option<String> {
    match value {
        Yaml::Bool(b) => Some(b.to_string()),
        Yaml::Number(n) => Some(n.to_string()),
        Yaml::String(s) => Some(s.clone()),
        Yaml::Null => Some(String::new()),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Source {
    pub locations: HashMap<Path, usize>,
    scalars: HashMap<Path, Range<usize>>,
    insertions: HashMap<Path, usize>,
}
struct Level {
    path: Path,
    next: Option<usize>,
    key: Option<String>,
    locked: bool,
}

// Saphyr includes whitespace and any trailing comment in the span of a
// quoted scalar. Semantic validation alone cannot detect lost comments.
// Stop at the closing quote, accounting for YAML's two escape conventions.
fn scalar_length(raw: &str, style: ScalarStyle, decoded: &str) -> Option<usize> {
    let quote = match style {
        ScalarStyle::SingleQuoted => b'\'',
        ScalarStyle::DoubleQuoted => b'"',
        ScalarStyle::Plain => return raw.starts_with(decoded).then_some(decoded.len()),
        _ => return None,
    };
    let bytes = raw.as_bytes();
    if bytes.first() != Some(&quote) {
        return None;
    }
    let mut i = 1;
    while i < bytes.len() {
        let c = bytes[i];
        i += 1;
        if quote == b'"' && c == b'\\' {
            i += 1;
        } else if c == quote {
            if quote == b'\'' && bytes.get(i) == Some(&quote) {
                i += 1;
            } else {
                let tail = raw.get(i..)?.trim_start();
                return (tail.is_empty() || tail.starts_with('#')).then_some(i);
            }
        }
    }
    None
}

impl Source {
    // Limit both parsing work and index size on small devices. All unindexed
    // values remain accessible in the source editor.
    pub fn read(input: &str) -> Option<Self> {
        if input.len() > 1024 * 1024 {
            return None;
        }
        let mut source = Self::default();
        let mut stack: Vec<Level> = vec![];
        // A non-ASCII line may contain thousands of flow scalars. Index
        // character boundaries once so looking up a span stays constant time.
        let offsets = (!input.is_ascii()).then(|| {
            input
                .char_indices()
                .map(|(i, _)| i)
                .chain([input.len()])
                .collect::<Vec<_>>()
        });
        let offset = |mark: Marker| -> Option<usize> {
            match &offsets {
                None => Some(mark.index()).filter(|i| *i <= input.len()),
                Some(bytes) => bytes.get(mark.index()).copied(),
            }
        };
        let mut budget = 2 * 1024 * 1024usize;
        for (i, event) in Parser::new_from_str(input).enumerate() {
            if i > 24_000 || stack.len() > 48 {
                return None;
            }
            let (event, span) = event.ok()?;
            match &event {
                Event::MappingEnd | Event::SequenceEnd => {
                    stack.pop()?;
                    continue;
                }
                Event::MappingStart(..)
                | Event::SequenceStart(..)
                | Event::Scalar(..)
                | Event::Alias(_) => {}
                _ => continue,
            }
            let (mut path, mut locked) = (Vec::new(), false);
            if let Some(level) = stack.last_mut() {
                let part = if let Some(index) = &mut level.next {
                    let part = Part::Index(*index);
                    *index += 1;
                    part
                } else if let Some(key) = level.key.take() {
                    Part::Key(key)
                } else if let Event::Scalar(key, _, 0, None) = &event {
                    if key.len() > 512 {
                        return None;
                    }
                    level.key = Some(key.to_string());
                    continue;
                } else {
                    return None;
                };
                locked = level.locked || part.key() == "<<";
                path.clone_from(&level.path);
                path.push(part);
            }
            budget = budget.checked_sub(path.iter().map(|p| p.key().len() + 16).sum::<usize>())?;
            source.locations.insert(path.clone(), span.start.line());
            match event {
                Event::MappingStart(anchor, ref tag) | Event::SequenceStart(anchor, ref tag) => {
                    locked |= anchor != 0 || tag.is_some();
                    if !locked {
                        source.insertions.insert(path.clone(), offset(span.start)?);
                    }
                    stack.push(Level {
                        path,
                        next: matches!(event, Event::SequenceStart(..)).then_some(0),
                        key: None,
                        locked,
                    });
                }
                Event::Scalar(decoded, style, 0, None)
                    if !locked
                        && !matches!(style, ScalarStyle::Folded | ScalarStyle::Literal)
                        && span.start.line() == span.end.line() =>
                {
                    let range = offset(span.start)?..offset(span.end)?;
                    if let Some(raw) = input.get(range.clone())
                        && let Some(n) = scalar_length(raw, style, &decoded)
                        && n > 0
                    {
                        source.scalars.insert(path, range.start..range.start + n);
                    }
                }
                _ => {}
            }
        }
        stack.is_empty().then_some(source)
    }

    pub fn editable(&self, path: &[Part]) -> bool {
        self.scalars.contains_key(path)
    }

    pub fn replace(&self, input: &str, doc: &Yaml, path: &[Part], value: Yaml) -> Option<String> {
        let span = self.scalars.get(path)?.clone();
        let raw = input.get(span.clone())?;
        let original = at(doc, path)?;
        // Avoid changing a quoted string to a number or a boolean. In particular
        // a single-quoted Compose value must keep literal dollar signs.
        let replacement = match &value {
            Yaml::String(s) if raw.starts_with('\'') => format!("'{}'", s.replace('\'', "''")),
            Yaml::String(s) if !raw.starts_with('"') && plain(s) => s.clone(),
            Yaml::String(s) => serde_json::to_string(s).ok()?,
            Yaml::Bool(_) | Yaml::Number(_) | Yaml::Null => text(&value)?,
            _ => return None,
        };
        if original == &value {
            return Some(input.to_owned());
        }
        let mut desired = doc.clone();
        *at_mut(&mut desired, path)? = value;
        checked(input, span, &replacement, &desired)
    }

    /// Insert a key or a list item at the start of a collection. In a block
    /// collection the first existing entry keeps its original indentation.
    pub fn insert(
        &self,
        input: &str,
        doc: &Yaml,
        path: &[Part],
        key: Option<&str>,
        value: Yaml,
    ) -> Option<String> {
        let pos = *self.insertions.get(path)?;
        let mut desired = doc.clone();
        let parent = at_mut(&mut desired, path)?;
        let mut entry = serde_json::to_string(&value).ok()?;
        let (empty, flow_open) = if let Some(key) = key {
            let map = parent.as_mapping_mut()?;
            // Merges may supply an entire inherited environment or ports
            // list. A new explicit key could silently shadow that mapping.
            if map.contains_key("<<") || map.contains_key(key) || key.contains(['\n', '\r']) {
                return None;
            }
            let escaped = if plain(key) {
                key.to_owned()
            } else {
                serde_json::to_string(key).ok()?
            };
            entry = format!("{escaped}: {entry}");
            let empty = map.is_empty();
            map.insert(Yaml::String(key.into()), value);
            (empty, '{')
        } else {
            let list = parent.as_sequence_mut()?;
            let empty = list.is_empty();
            list.insert(0, value);
            (empty, '[')
        };
        if input.get(pos..)?.starts_with(flow_open) {
            if !empty {
                entry.push_str(", ");
            }
            checked(input, pos + 1..pos + 1, &entry, &desired)
        } else {
            let indent = input.get(..pos)?.rsplit('\n').next()?;
            if !indent.bytes().all(|b| b == b' ') || empty {
                return None;
            }
            if key.is_none() {
                entry.insert_str(0, "- ");
            }
            let newline = if input.contains("\r\n") { "\r\n" } else { "\n" };
            entry.push_str(newline);
            entry.push_str(indent);
            checked(input, pos..pos, &entry, &desired)
        }
    }
}

fn plain(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/@=".contains(&b))
        && !s.starts_with(['-', ':', '@'])
        && !s.ends_with(':')
        && !matches!(s.to_ascii_lowercase().as_str(), "yes" | "no" | "on" | "off")
        && serde_yaml::from_str::<Yaml>(s)
            .ok()
            .is_some_and(|v| v.as_str() == Some(s))
}
fn at_mut<'a>(mut doc: &'a mut Yaml, path: &[Part]) -> Option<&'a mut Yaml> {
    for part in path {
        doc = match part {
            Part::Key(k) => doc.get_mut(k.as_str())?,
            Part::Index(i) => doc.get_mut(*i)?,
        };
    }
    Some(doc)
}
fn checked(input: &str, span: Range<usize>, value: &str, desired: &Yaml) -> Option<String> {
    let mut result = input.to_owned();
    result.get(span.clone())?;
    result.replace_range(span, value);
    // Independent semantic guard against parser differences, alias side
    // effects, duplicate keys, accidental type coercions and stale offsets.
    let actual = serde_yaml::from_str::<Yaml>(&result).ok()?;
    (actual == *desired).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn path(parts: &[&str]) -> Path {
        parts.iter().copied().map(Into::into).collect()
    }

    #[test]
    fn targeted_edit_preserves_unicode_quotes_anchors_and_endings() {
        let doc = "# état\r\nx-db: &db\r\n  restart: always\r\nservices:\r\n  api:\r\n    <<: *db\r\n    environment: {VILLE: 'Lyon', API_KEY: secret} # région\r\n    image: nginx # conserver\r\n";
        let src = Source::read(doc).unwrap();
        let data = serde_yaml::from_str(doc).unwrap();
        let key = path(&["services", "api", "environment", "VILLE"]);
        let next = src
            .replace(doc, &data, &key, Yaml::String("L'Haÿ".into()))
            .unwrap();
        assert_eq!(next, doc.replace("'Lyon'", "'L''Haÿ'"));
        assert!(!src.editable(&path(&["x-db", "restart"])));
        assert!(!src.editable(&path(&["services", "api", "<<", "restart"])));
        let image = path(&["services", "api", "image"]);
        let next = src
            .replace(doc, &data, &image, Yaml::String("nginx:stable".into()))
            .unwrap();
        assert_eq!(next, doc.replace("nginx", "nginx:stable"));
    }

    #[test]
    fn nested_and_flow_insertions_preserve_comments() {
        for doc in [
            "services:\n  web:\n    image: nginx # base\n    environment:\n      KEY: other\n    ports:\n      - '80:80'\n",
            "services: {web: {image: nginx, environment: {KEY: other}, ports: ['80:80']}} # base\n",
        ] {
            let data = serde_yaml::from_str(doc).unwrap();
            let src = Source::read(doc).unwrap();
            let key = path(&["services", "web", "environment"]);
            assert!(
                src.insert(doc, &data, &key, Some("KEY"), Yaml::String("bad".into()))
                    .is_none()
            );
            let next = src
                .insert(doc, &data, &key, Some("NEW"), Yaml::String("true".into()))
                .unwrap();
            assert!(next.contains("# base") && next.contains("NEW: \"true\""));
            let key = path(&["services", "web", "ports"]);
            let next = src
                .insert(doc, &data, &key, None, Yaml::String("443:443".into()))
                .unwrap();
            assert!(next.contains("# base") && next.contains("'80:80'"));
        }
    }

    #[test]
    fn quoted_values_keep_inline_comments_whitespace_and_escape_sequences() {
        for (old, new) in [
            (r#""8080""#, r#""8088""#),
            (r#""a\\""#, r#""8088""#),
            (r##""a\"#b""##, r#""8088""#),
            ("'L''Haÿ #1'", "'8088'"),
        ] {
            let input = format!(
                "services:\n  web:\n    ports:\n      - target: 80\n        published: {old}  # accès 'public' \"web\"\n        protocol: tcp\n"
            );
            let data = serde_yaml::from_str(&input).unwrap();
            let src = Source::read(&input).unwrap();
            let mut field = path(&["services", "web", "ports"]);
            field.extend([Part::Index(0), "published".into()]);
            let next = src.replace(&input, &data, &field, "8088".into()).unwrap();
            assert_eq!(next, input.replacen(old, new, 1));
        }
    }

    #[test]
    fn scalar_replacement_is_guarded() {
        let doc = "a: text\nb: |\n  long\n  string\n";
        let src = Source::read(doc).unwrap();
        let data = serde_yaml::from_str(doc).unwrap();
        assert!(!src.editable(&path(&["b"])));
        let next = src
            .replace(doc, &data, &path(&["a"]), Yaml::String("false".into()))
            .unwrap();
        assert_eq!(next, doc.replace("text", "\"false\""));
        assert!(
            src.replace(
                "b: text\na: text\n",
                &data,
                &path(&["a"]),
                Yaml::String("false".into())
            )
            .is_none()
        );
    }
}
