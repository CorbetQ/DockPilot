//! egui emits IMEOutput only while the editor is visible. During adjustResize
//! that can be false for a few frames as the parent scrolls the field into
//! view. Sending the resulting hide/show pair through winit collapses the IME.
//! Keep ownership by editor ID and run requests on Android's UI thread.
use eframe::egui::{Context, Id};
use std::time::{Duration, Instant};

const GRACE: Duration = Duration::from_millis(150);
const RETRY: Duration = Duration::from_millis(90);

#[derive(Default)]
struct Keyboard {
    editor: Option<Id>,
    blur: Option<Instant>,
    retry: Option<Instant>,
    attempts: u8,
    generation: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Command {
    Show,
    Hide,
}

impl Keyboard {
    fn update(&mut self, ctx: &Context, now: Instant) -> Option<Command> {
        // Own the IME lifecycle exclusively. In particular winit must not also
        // ask the decor view (often not the served view) to show an implicit IME.
        let ime = ctx.output_mut(|out| out.ime.take());
        if ctx.will_discard() {
            return None;
        }
        let (active, retap) = ctx.input(|i| {
            let click = i.pointer.any_click()
                && ime.is_some_and(|field| {
                    i.pointer
                        .interact_pos()
                        .is_some_and(|pos| field.rect.expand(12.).contains(pos))
                });
            (i.focused, click)
        });
        let focused = ctx.memory(|m| m.focused());
        let next = if !active {
            if let Some(editor) = self.editor {
                ctx.memory_mut(|m| m.surrender_focus(editor));
            }
            None
        } else if ime.is_some() {
            focused
        } else {
            // An off-screen editor still owns keyboard input. Other widgets
            // (including buttons with keyboard focus) do not.
            focused.filter(|id| Some(*id) == self.editor)
        };
        let request = self.transition(now, next, active, retap);
        if let Some(until) = self.blur.or(self.retry) {
            ctx.request_repaint_after(until.saturating_duration_since(now));
        }
        request
    }

    fn transition(
        &mut self,
        now: Instant,
        next: Option<Id>,
        active: bool,
        retap: bool,
    ) -> Option<Command> {
        let command = if let Some(id) = next {
            self.blur = None;
            let changed = self.editor.replace(id) != Some(id);
            if changed || retap {
                self.attempts = 0;
            } else if self.retry.is_none_or(|t| t > now) {
                // In particular, do not countermand Back while focus stays put.
                return None;
            }
            self.attempts += 1;
            Command::Show
        } else {
            self.editor?;
            // A touch on another field can move focus in two frames. Don't
            // close the keyboard between them. Losing window focus is final.
            if active && *self.blur.get_or_insert(now + GRACE) > now {
                return None;
            }
            self.blur = None;
            self.editor = None;
            Command::Hide
        };
        self.retry = None;
        self.generation += 1;
        Some(command)
    }

    fn failed_show(&mut self, now: Instant, generation: u64) -> bool {
        if self.generation != generation || self.editor.is_none() || self.attempts >= 3 {
            return false;
        }
        self.retry = Some(now + RETRY);
        true
    }
}

#[cfg(target_os = "android")]
pub(super) fn install(ctx: &Context) {
    use super::{ACTIVITY, with_activity};
    use std::sync::{Arc, Mutex};

    let state = Arc::new(Mutex::new(Keyboard::default()));
    ctx.on_end_pass(
        "android_keyboard",
        Arc::new(move |ctx| {
            let Ok(mut keyboard) = state.lock() else {
                return;
            };
            let Some(command) = keyboard.update(ctx, Instant::now()) else {
                return;
            };
            let generation = keyboard.generation;
            drop(keyboard);
            let Some(app) = ACTIVITY.with_borrow(Clone::clone) else {
                return;
            };
            let state = Arc::clone(&state);
            let activity = app.clone();
            let ctx = ctx.clone();
            app.run_on_java_main_thread(Box::new(move || {
                // Posted callbacks from a previous editor must not affect its successor.
                if !state.lock().is_ok_and(|s| s.generation == generation) {
                    return;
                }
                let accepted = with_activity(&activity, |env, ctx| apply(env, ctx, command));
                if command == Command::Show
                    && accepted != Some(true)
                    && state
                        .lock()
                        .is_ok_and(|mut s| s.failed_show(Instant::now(), generation))
                {
                    ctx.request_repaint_after(RETRY);
                }
            }));
        }),
    );
}

#[cfg(target_os = "android")]
fn apply(
    env: &mut jni::Env<'_>,
    activity: &jni::objects::JObject<'_>,
    command: Command,
) -> jni::errors::Result<bool> {
    use jni::{JValue, jni_sig, jni_str};
    let name = env.new_string("input_method")?;
    let manager = env
        .call_method(
            activity,
            jni_str!("getSystemService"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
            &[JValue::Object(&name)],
        )?
        .l()?;
    if command == Command::Hide {
        let window = env
            .call_method(
                activity,
                jni_str!("getWindow"),
                jni_sig!("()Landroid/view/Window;"),
                &[],
            )?
            .l()?;
        let decor = env
            .call_method(
                &window,
                jni_str!("getDecorView"),
                jni_sig!("()Landroid/view/View;"),
                &[],
            )?
            .l()?;
        let token = env
            .call_method(
                &decor,
                jni_str!("getWindowToken"),
                jni_sig!("()Landroid/os/IBinder;"),
                &[],
            )?
            .l()?;
        return env
            .call_method(
                &manager,
                jni_str!("hideSoftInputFromWindow"),
                jni_sig!("(Landroid/os/IBinder;I)Z"),
                &[JValue::Object(&token), JValue::Int(0)],
            )?
            .z();
    }
    if !env
        .call_method(activity, jni_str!("hasWindowFocus"), jni_sig!("()Z"), &[])?
        .z()?
    {
        return Ok(false);
    }
    let mut view = env
        .call_method(
            activity,
            jni_str!("getCurrentFocus"),
            jni_sig!("()Landroid/view/View;"),
            &[],
        )?
        .l()?;
    if view.is_null() {
        // Some launchers restore a NativeActivity with no focused view. Its
        // content frame owns the native surface as its first (and only) child.
        let id = env
            .get_static_field(jni_str!("android/R$id"), jni_str!("content"), jni_sig!("I"))?
            .i()?;
        let content = env
            .call_method(
                activity,
                jni_str!("findViewById"),
                jni_sig!("(I)Landroid/view/View;"),
                &[JValue::Int(id)],
            )?
            .l()?;
        if content.is_null() {
            return Ok(false);
        }
        view = env
            .call_method(
                &content,
                jni_str!("getChildAt"),
                jni_sig!("(I)Landroid/view/View;"),
                &[JValue::Int(0)],
            )?
            .l()?;
        if view.is_null() {
            return Ok(false);
        }
        env.call_method(
            &view,
            jni_str!("setFocusableInTouchMode"),
            jni_sig!("(Z)V"),
            &[JValue::Bool(true)],
        )?;
        if !env
            .call_method(&view, jni_str!("requestFocus"), jni_sig!("()Z"), &[])?
            .z()?
        {
            return Ok(false);
        }
    }
    // Explicit, without SHOW_FORCED, which would outlive the activity.
    env.call_method(
        &manager,
        jni_str!("showSoftInput"),
        jni_sig!("(Landroid/view/View;I)Z"),
        &[JValue::Object(&view), JValue::Int(0)],
    )?
    .z()
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::*;

    #[test]
    fn switch_field_then_wait_for_actual_blur() {
        let mut kb = Keyboard::default();
        let t = Instant::now();
        let a = Some(Id::new("host"));
        let b = Some(Id::new("password"));
        assert_eq!(kb.transition(t, a, true, false), Some(Command::Show));
        assert_eq!(kb.transition(t, None, true, false), None);
        assert_eq!(kb.transition(t, b, true, false), Some(Command::Show));
        assert_eq!(kb.transition(t + GRACE, b, true, false), None);
        assert_eq!(kb.transition(t + GRACE, None, true, false), None);
        assert_eq!(
            kb.transition(t + 2 * GRACE, None, true, false),
            Some(Command::Hide)
        );
        assert_eq!(kb.transition(t + 3 * GRACE, None, true, false), None);
    }

    #[test]
    fn reject_stale_callbacks_and_retry_only_explicit_failures() {
        let mut kb = Keyboard::default();
        let field = Some(Id::new("editor"));
        let start = Instant::now();
        for n in 1..=3 {
            let t = start + (n - 1) * RETRY;
            assert_eq!(kb.transition(t, field, true, false), Some(Command::Show));
            assert_eq!(kb.failed_show(t, kb.generation), n < 3);
            assert_eq!(kb.transition(t, field, true, false), None);
        }
        let t = start + 5 * RETRY;
        assert_eq!(kb.transition(t, field, true, false), None);
        assert_eq!(kb.transition(t, field, true, true), Some(Command::Show));
        let old = kb.generation;
        assert_eq!(kb.transition(t, None, false, false), Some(Command::Hide));
        assert!(!kb.failed_show(t, old));
    }

    #[test]
    fn clipped_text_input_stays_focused_and_retap_reopens_keyboard() {
        let ctx = Context::default();
        let mut kb = Keyboard::default();
        let mut value = String::new();
        let id = Id::new("field");
        let mut t = Instant::now();
        let mut frame = |height, events: Vec<Event>, initial| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(390., height))),
                events,
                ..Default::default()
            };
            let mut action = None;
            t += Duration::from_millis(300);
            let output = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    ui.add_space(475.);
                    if initial {
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    ui.add(TextEdit::singleline(&mut value).id(id).password(true));
                });
                action = kb.update(ctx, t);
            });
            assert!(output.platform_output.ime.is_none());
            action
        };
        assert_eq!(frame(844., vec![], true), Some(Command::Show));
        for height in [470., 390., 360., 360.] {
            assert_eq!(frame(height, vec![], false), None);
        }
        assert_eq!(frame(360., vec![Event::Text("é".into())], false), None);
        assert_eq!(frame(844., vec![], false), None);
        let pos = pos2(50., 490.);
        let tap = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        };
        assert_eq!(
            frame(844., vec![Event::PointerMoved(pos), tap(true)], false),
            None
        );
        assert_eq!(
            frame(844., vec![tap(false), Event::PointerGone], false),
            Some(Command::Show)
        );
        assert_eq!(value, "é");
    }

    fn type_in_login(label: &str, text: &str, api: bool) -> crate::Login {
        let ctx = Context::default();
        let mut app = crate::Pilot::new(&ctx);
        app.form = crate::Login {
            user: "root".into(),
            port: "22".into(),
            ..Default::default()
        };
        let mut t = 0.;
        let mut frame = |bottom, events| {
            t += 0.05;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(390., 844.))),
                safe_area_insets: Some(SafeAreaInsets(epaint::MarginF32 {
                    top: 31.,
                    bottom,
                    ..Default::default()
                })),
                time: Some(t),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| app.draw(ctx))
        };
        for _ in 0..4 {
            frame(24., vec![]);
        }
        let mut tap_label = |label: &str, offset: Vec2| {
            let output = frame(24., vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    epaint::Shape::Text(txt) if txt.galley.job.text == label => {
                        Some(txt.pos + offset)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"));
            let tap = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::default(),
            };
            frame(24., vec![Event::PointerMoved(pos), tap(true)]);
            frame(24., vec![tap(false), Event::PointerGone]);
            for _ in 0..3 {
                frame(24., vec![]);
            }
        };
        if api {
            tap_label("API", vec2(8., 7.));
        }
        tap_label(label, vec2(40., 44.));
        let before = frame(24., vec![])
            .platform_output
            .ime
            .expect("field focused");
        let needs_scroll = before.rect.bottom() > 450.;
        for bottom in [57., 125., 180., 290., 380.] {
            let frame = frame(bottom, vec![]);
            if !needs_scroll {
                assert_eq!(frame.platform_output.ime, Some(before));
            }
        }
        for _ in 0..10 {
            frame(380., vec![]);
        }
        let output = frame(380., vec![Event::Text(text.into())]);
        let after = output.platform_output.ime.expect("field still focused");
        assert!(ctx.content_rect().contains_rect(after.rect));
        if api {
            assert!(app.api.open);
            let masked = epaint::text::PASSWORD_REPLACEMENT_CHAR
                .to_string()
                .repeat(text.chars().count());
            let mut found = false;
            for shape in output.shapes {
                if let epaint::Shape::Text(t) = shape.shape {
                    assert!(!t.galley.job.text.contains(text));
                    found |= t.galley.job.text == masked;
                }
            }
            assert!(
                found,
                "API password should appear masked above the keyboard"
            );
        }
        app.form
    }

    #[test]
    fn phone_login_keeps_the_same_host_field_during_keyboard_resize() {
        let form = type_in_login("Adresse IP", "192.0.2.7", false);
        assert_eq!(form.host, "192.0.2.7");
    }

    #[test]
    fn phone_login_scrolls_the_password_above_the_keyboard() {
        let form = type_in_login("Mot de passe SSH", "sample", false);
        assert_eq!(form.password, "sample");
    }

    #[test]
    fn phone_login_opens_api_and_keeps_password_masked_above_keyboard() {
        type_in_login("Mot de passe API · admin", "testapi", true);
    }
}
