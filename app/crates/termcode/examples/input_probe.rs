//! Phase 0 probe: is gpui-component's Textarea good enough for the docked rich input box?
//! Run: cargo run --release --example input_probe
//! Prints the value to stderr on every change so behaviour can be checked from a script.

use gpui::{App, AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, WindowBounds, WindowOptions, div, px, size};
use gpui_component::Root;
use gpui_component::input::{InputEvent, Textarea, TextareaState};

struct Probe {
    input: Entity<TextareaState>,
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let value = self.input.read(cx).value();
        div()
            .size_full()
            .p_4()
            .gap_4()
            .flex()
            .flex_col()
            .child(Textarea::new(&self.input))
            .child(format!("value: {value:?}"))
    }
}

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        gpui_component::init(cx);
        let bounds = Bounds::centered(None, size(px(700.), px(400.)), cx);
        cx.open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            |window, cx| {
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx).auto_grow(1, 6).placeholder("Ask Claude…")
                });
                let view = cx.new(|cx| {
                    cx.subscribe(&input, |_, input, e: &InputEvent, cx| {
                        if matches!(e, InputEvent::Change) {
                            eprintln!("value={:?}", input.read(cx).value());
                        }
                        cx.notify();
                    })
                    .detach();
                    Probe { input: input.clone() }
                });
                input.update(cx, |s, cx| s.focus(window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
