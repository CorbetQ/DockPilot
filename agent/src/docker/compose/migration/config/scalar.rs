//! Edit one plain or quoted scalar in place, preserving whitespace, comments,
//! anchors elsewhere in the document and line endings. Never reserialize YAML.
use super::{IMAGE_ERROR, Yaml};
use anyhow::{Context, Result, ensure};
use saphyr_parser::{Event, Parser, ScalarStyle};
use std::ops::Range;

enum Frame {
    Key,
    Value(bool),
    Other,
}

fn span(input: &str, service: &str, old: &str) -> Option<Range<usize>> {
    let path = ["services", service, "image"];
    let mut stack = Vec::new();
    for event in Parser::new_from_str(input) {
        let (event, span) = event.ok()?;
        match event {
            Event::MappingEnd | Event::SequenceEnd => {
                stack.pop()?;
                continue;
            }
            Event::MappingStart(..)
            | Event::SequenceStart(..)
            | Event::Scalar(..)
            | Event::Alias(..) => {}
            _ => continue,
        }
        let depth = stack.len();
        let wanted = match stack.last_mut() {
            None => true,
            Some(Frame::Other) => false,
            Some(frame @ Frame::Key) => {
                let Event::Scalar(key, _, 0, None) = &event else {
                    return None;
                };
                *frame = Frame::Value(path.get(depth - 1) == Some(&key.as_ref()));
                continue;
            }
            Some(frame @ Frame::Value(_)) => {
                let matching = matches!(frame, Frame::Value(true));
                *frame = Frame::Key;
                matching
            }
        };
        match event {
            Event::MappingStart(0, None) if wanted && depth < path.len() => stack.push(Frame::Key),
            Event::MappingStart(..) | Event::SequenceStart(..) => stack.push(Frame::Other),
            Event::Scalar(value, style, 0, None)
                if wanted && depth == path.len() && value == old =>
            {
                // Saphyr indexes characters, Rust strings use byte offsets.
                let (offset, _) = input.char_indices().nth(span.start.index())?;
                let start = offset
                    + match style {
                        ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted => 1,
                        ScalarStyle::Plain => 0,
                        _ => return None,
                    };
                let range = start..start + old.len();
                return (input.get(range.clone())? == old).then_some(range);
            }
            _ => {}
        }
    }
    None
}

pub(super) fn replace(
    input: &str,
    doc: &mut Yaml,
    service: &str,
    old: &str,
    new: &str,
) -> Result<String> {
    let range = span(input, service, old).context(IMAGE_ERROR)?;
    let mut output = input.to_owned();
    output.replace_range(range, new);
    // Compare the entire document to catch alias side effects and parser
    // discrepancies. A declaration has already been checked before this edit.
    doc["services"][service]["image"] = Yaml::String(new.into());
    ensure!(
        serde_yaml::from_str::<Yaml>(&output).as_ref().ok() == Some(doc),
        IMAGE_ERROR
    );
    Ok(output)
}
