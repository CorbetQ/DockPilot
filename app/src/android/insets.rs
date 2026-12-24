//! NativeActivity's content view is no longer automatically inset when targeting
//! Android 15. Union all occlusions in window pixels, then convert once to points.

// Bounds in window coordinates, exclusive at the right and bottom.
type Bounds = [i32; 4];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Window {
    size: [i32; 2],
    visible: Bounds,
}

fn intersection(a: Bounds, b: Bounds) -> Bounds {
    let c = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    if c[2] > c[0] && c[3] > c[1] { c } else { a }
}

impl Window {
    fn from_display(size: [i32; 2], origin: [i32; 2], mut visible: Bounds, insets: Bounds) -> Self {
        for (i, edge) in visible.iter_mut().enumerate() {
            *edge -= origin[i % 2];
        }
        Self::new(size, visible, insets)
    }

    fn new([w, h]: [i32; 2], visible: Bounds, [l, t, r, b]: Bounds) -> Self {
        let safe = intersection([0, 0, w, h], [l, t, w - r, h - b]);
        Self {
            size: [w, h],
            visible: intersection(safe, visible),
        }
    }
}

fn margins(size: [i32; 2], native: Bounds, window: Option<Window>) -> Bounds {
    // Rotation updates the native surface and DecorView on different threads.
    // Ignore measurements from a previous orientation until both axes fit.
    let window = window
        .filter(|w| w.size[0] >= size[0] && w.size[1] >= size[1])
        .unwrap_or(Window {
            size,
            visible: [0, 0, size[0], size[1]],
        });
    let valid_native = (0..2)
        .all(|i| native[i] >= 0 && native[i + 2] > native[i] && native[i + 2] <= window.size[i]);
    let safe = if valid_native {
        intersection(window.visible, native)
    } else {
        window.visible
    };
    let mut result = [0; 4];
    for axis in 0..2 {
        let end = axis + 2;
        let extent = size[axis];
        // Some window managers hand us a surface which already excludes bars
        // or the IME. Project window coordinates onto that surface just once.
        let origin = if valid_native && native[end] - native[axis] == extent {
            native[axis]
        } else if window.visible[end] - window.visible[axis] == extent {
            window.visible[axis]
        } else {
            0
        };
        let start = (safe[axis] - origin).max(0);
        let finish = (origin + extent - safe[end]).max(0);
        if start + finish < extent {
            result[axis] = start;
            result[end] = finish;
        }
    }
    result
}

#[cfg(target_os = "android")]
pub(crate) use platform::fit_screen;

#[cfg(target_os = "android")]
mod platform {
    use super::{Bounds, Window, margins};
    use crate::android::{ACTIVITY, with_activity};
    use android_activity::AndroidApp;
    use eframe::egui;
    use jni::{Env, JValue, errors::Result, jni_sig, jni_str, objects::JObject};
    use std::{
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    // Both android.graphics.Rect and android.graphics.Insets expose the same fields.
    fn edges(env: &mut Env<'_>, obj: &JObject<'_>) -> Result<Bounds> {
        Ok([
            env.get_field(obj, jni_str!("left"), jni_sig!("I"))?.i()?,
            env.get_field(obj, jni_str!("top"), jni_sig!("I"))?.i()?,
            env.get_field(obj, jni_str!("right"), jni_sig!("I"))?.i()?,
            env.get_field(obj, jni_str!("bottom"), jni_sig!("I"))?.i()?,
        ])
    }

    fn system_edges(env: &mut Env<'_>, root: &JObject<'_>) -> Result<Bounds> {
        if root.is_null() {
            return Ok([0; 4]);
        }
        let sdk = env
            .get_static_field(
                jni_str!("android/os/Build$VERSION"),
                jni_str!("SDK_INT"),
                jni_sig!("I"),
            )?
            .i()?;
        if sdk >= 30 {
            macro_rules! mask {
                ($name:literal) => {
                    env.call_static_method(
                        jni_str!("android/view/WindowInsets$Type"),
                        jni_str!($name),
                        jni_sig!("()I"),
                        &[],
                    )?
                    .i()?
                };
            }
            // Android computes the maximum per edge, even if the keyboard
            // covers the gesture strip or a cutout overlaps the status bar.
            let types = mask!("systemBars")
                | mask!("displayCutout")
                | mask!("ime")
                | mask!("mandatorySystemGestures");
            let insets = env
                .call_method(
                    root,
                    jni_str!("getInsets"),
                    jni_sig!("(I)Landroid/graphics/Insets;"),
                    &[JValue::Int(types)],
                )?
                .l()?;
            return edges(env, &insets);
        }
        // On 26–29 the visible display frame already excludes the bars/IME.
        // Cutouts can also intrude from either side in landscape.
        if sdk >= 28 {
            let cutout = env
                .call_method(
                    root,
                    jni_str!("getDisplayCutout"),
                    jni_sig!("()Landroid/view/DisplayCutout;"),
                    &[],
                )?
                .l()?;
            if !cutout.is_null() {
                return Ok([
                    env.call_method(&cutout, jni_str!("getSafeInsetLeft"), jni_sig!("()I"), &[])?
                        .i()?,
                    env.call_method(&cutout, jni_str!("getSafeInsetTop"), jni_sig!("()I"), &[])?
                        .i()?,
                    env.call_method(&cutout, jni_str!("getSafeInsetRight"), jni_sig!("()I"), &[])?
                        .i()?,
                    env.call_method(
                        &cutout,
                        jni_str!("getSafeInsetBottom"),
                        jni_sig!("()I"),
                        &[],
                    )?
                    .i()?,
                ]);
            }
        }
        Ok([0; 4])
    }

    fn read(env: &mut Env<'_>, activity: &JObject<'_>) -> Result<Option<Window>> {
        let window = env
            .call_method(
                activity,
                jni_str!("getWindow"),
                jni_sig!("()Landroid/view/Window;"),
                &[],
            )?
            .l()?;
        if window.is_null() {
            return Ok(None);
        }
        let decor = env
            .call_method(
                &window,
                jni_str!("peekDecorView"),
                jni_sig!("()Landroid/view/View;"),
                &[],
            )?
            .l()?;
        if decor.is_null() {
            return Ok(None);
        }
        let width = env
            .call_method(&decor, jni_str!("getWidth"), jni_sig!("()I"), &[])?
            .i()?;
        let height = env
            .call_method(&decor, jni_str!("getHeight"), jni_sig!("()I"), &[])?
            .i()?;
        if width <= 0 || height <= 0 {
            return Ok(None);
        }
        // The visible frame uses display coordinates. Offset it for split-screen
        // windows, letterboxing and older devices with an already fitted decor.
        let location = env.new_int_array(2)?;
        env.call_method(
            &decor,
            jni_str!("getLocationOnScreen"),
            jni_sig!("([I)V"),
            &[JValue::Object(&location)],
        )?;
        let mut origin = [0; 2];
        location.get_region(env, 0, &mut origin)?;
        let frame = env.new_object(jni_str!("android/graphics/Rect"), jni_sig!("()V"), &[])?;
        env.call_method(
            &decor,
            jni_str!("getWindowVisibleDisplayFrame"),
            jni_sig!("(Landroid/graphics/Rect;)V"),
            &[JValue::Object(&frame)],
        )?;
        let visible = edges(env, &frame)?;
        let root = env
            .call_method(
                &decor,
                jni_str!("getRootWindowInsets"),
                jni_sig!("()Landroid/view/WindowInsets;"),
                &[],
            )?
            .l()?;
        Ok(Some(Window::from_display(
            [width, height],
            origin,
            visible,
            system_edges(env, &root)?,
        )))
    }

    #[derive(Default)]
    struct State {
        window: Option<Window>,
        pending: bool,
        last: Option<Instant>,
        animate_until: Option<Instant>,
    }
    thread_local! {
        static STATE: Arc<Mutex<State>> = Arc::default();
    }

    // android_main runs separately from Android's view hierarchy. Only inspect
    // Views on the Java UI thread and never wait for it from the render thread.
    fn snapshot(app: &AndroidApp, ctx: &egui::Context, interaction: bool) -> Option<Window> {
        STATE.with(|cache| {
            let now = Instant::now();
            let mut state = cache.lock().ok()?;
            if interaction {
                state.animate_until = Some(now + Duration::from_millis(500));
            }
            let burst = state.animate_until.is_some_and(|until| now < until);
            let latest = state.window;
            let due = !state.pending
                && state
                    .last
                    .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(24));
            if due {
                state.pending = true;
                state.last = Some(now);
            }
            drop(state);
            if burst {
                ctx.request_repaint_after(Duration::from_millis(32));
            }
            if due {
                let activity = app.clone();
                let ctx = ctx.clone();
                let cache = Arc::clone(cache);
                app.run_on_java_main_thread(Box::new(move || {
                    let next = with_activity(&activity, read).flatten();
                    if let Ok(mut state) = cache.lock() {
                        state.pending = false;
                        if state.window != next {
                            state.window = next;
                            state.animate_until = Some(Instant::now() + Duration::from_millis(400));
                            drop(state);
                            ctx.request_repaint();
                        }
                    }
                }));
            }
            latest
        })
    }

    pub(crate) fn fit_screen(ctx: &egui::Context, input: &mut egui::RawInput) {
        let Some(screen) = input.screen_rect else {
            return;
        };
        let Some(app) = ACTIVITY.with_borrow(Clone::clone) else {
            return;
        };
        // Context::pixels_per_point() belongs to the previous pass. Use the same
        // scale as egui-winit for the incoming frame, including on density changes.
        let scale = input
            .viewport()
            .native_pixels_per_point
            .map(|v| v * ctx.zoom_factor())
            .unwrap_or_else(|| ctx.pixels_per_point());
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let size = [
            (screen.width() * scale).round() as i32,
            (screen.height() * scale).round() as i32,
        ];
        let r = app.content_rect();
        let touched = input.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::PointerButton { .. } | egui::Event::Key { .. }
            )
        });
        let window = snapshot(&app, ctx, touched);
        let [left, top, right, bottom] = margins(size, [r.left, r.top, r.right, r.bottom], window);
        // Explicit zeros clear egui's previous IME insets when the keyboard closes.
        input.safe_area_insets = Some(egui::SafeAreaInsets(egui::epaint::MarginF32 {
            left: left as f32 / scale,
            top: top as f32 / scale,
            right: right as f32 / scale,
            bottom: bottom as f32 / scale,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edge_to_edge_portrait_and_both_landscape_cutouts() {
        let size = [1080, 2400];
        let full = [0, 0, 1080, 2400];
        let window = Window::new(size, [0, 68, 1080, 2310], [0, 102, 0, 72]);
        assert_eq!(margins(size, full, Some(window)), [0, 102, 0, 90]);
        for sides in [[138, 48, 72, 0], [72, 48, 138, 0]] {
            let landscape = Window::new([2400, 1080], [0, 0, 2400, 1080], sides);
            assert_eq!(
                margins([2400, 1080], [0, 0, 2400, 1080], Some(landscape)),
                sides
            );
        }
    }

    #[test]
    fn bars_and_keyboard_are_not_added_twice() {
        let size = [1080, 2400];
        let native = [0, 72, 1080, 2256];
        let bars = Window::new(size, native, [0, 72, 0, 144]);
        assert_eq!(margins(size, native, Some(bars)), [0, 72, 0, 144]);
        let ime = Window::new(size, [0, 72, 1080, 1470], [0, 72, 0, 930]);
        assert_eq!(margins(size, native, Some(ime)), [0, 72, 0, 930]);
        assert_eq!(margins([1080, 1398], ime.visible, Some(ime)), [0; 4]);
        assert_eq!(
            margins([1080, 1470], [0, 72, 1080, 1470], Some(ime)),
            [0, 72, 0, 0]
        );
        assert_eq!(margins(size, [0; 4], None), [0; 4]);
    }

    #[test]
    fn split_screen_uses_local_coordinates_and_resets_after_keyboard() {
        let size = [800, 900];
        let origin = [280, 1140];
        let native = [0, 0, 800, 900];
        let older = Window::from_display(size, origin, [280, 1140, 1080, 1640], [0; 4]);
        assert_eq!(margins(size, native, Some(older)), [0, 0, 0, 400]);
        let fitted = Window::from_display(size, origin, [280, 1140, 1080, 2040], [0; 4]);
        assert_eq!(margins(size, native, Some(fitted)), [0; 4]);
    }

    #[test]
    fn preserve_even_a_short_keyboard_view_and_ignore_stale_orientation() {
        let size = [2400, 1080];
        let keyboard = Window::new(size, [0, 0, 2400, 315], [0, 60, 0, 765]);
        assert_eq!(margins(size, [0; 4], Some(keyboard)), [0, 60, 0, 765]);
        assert_eq!(
            margins([1080, 2400], [0, 0, 2400, 315], Some(keyboard)),
            [0; 4]
        );
        assert_eq!(margins(size, [90, 42, 2310, 860], None), [90, 42, 90, 220]);
    }
}
