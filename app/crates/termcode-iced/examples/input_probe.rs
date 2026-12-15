//! Phase 0 probe: is iced's built-in text_editor good enough for the docked rich input box?
//! Run: cargo run --release -p termcode-iced --example input_probe
//! Prints the value to stderr on every edit so behaviour can be checked from a script.
//! Enter submits, Shift+Enter inserts a newline (the binding a chat box needs).

use iced::keyboard::{Key, key::Named};
use iced::widget::{column, text, text_editor};
use iced::{Element, Length, Size};

#[derive(Default)]
struct Probe {
    content: text_editor::Content,
}

#[derive(Debug, Clone)]
enum Message {
    Edit(text_editor::Action),
    Submit,
}

fn update(p: &mut Probe, m: Message) {
    match m {
        Message::Edit(a) => {
            let edit = a.is_edit();
            p.content.perform(a);
            if edit {
                eprintln!("value={:?}", p.content.text());
            }
        }
        Message::Submit => eprintln!("submit={:?}", p.content.text()),
    }
}

fn view(p: &Probe) -> Element<'_, Message> {
    column![
        text_editor(&p.content)
            .placeholder("Ask Claude…")
            .on_action(Message::Edit)
            // Auto-grow: shrink to content, capped at ~6 lines.
            .height(Length::Shrink)
            .max_height(6.0 * 20.8 + 10.0)
            .key_binding(|kp| match kp.key.as_ref() {
                Key::Named(Named::Enter) if !kp.modifiers.shift() => {
                    Some(text_editor::Binding::Custom(Message::Submit))
                }
                _ => text_editor::Binding::from_key_press(kp),
            }),
        text(format!("value: {:?}", p.content.text())),
    ]
    .padding(16)
    .spacing(16)
    .into()
}

fn main() -> iced::Result {
    iced::application(Probe::default, update, view).window_size(Size::new(700.0, 400.0)).run()
}
