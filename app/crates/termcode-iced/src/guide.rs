//! The Guide (the tab row's "?", or "?" when no field has focus): throbac's keys and gestures.
//! One table: when a shortcut changes, change it here.

use iced::font::Weight;
use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Element, Font, Length};

use crate::terminal::FONT;
use crate::theme::p;
use crate::{Message, UI_FONT, modal};

/// (group, [(keys, what they do)]).
const GUIDE: &[(&str, &[(&str, &str)])] = &[
    (
        "Tabs and workspaces",
        &[
            ("Ctrl+Shift+`", "New tab menu: Claude Code, Shell, Resume a Claude session"),
            ("Ctrl+Shift+T", "New shell tab"),
            ("Ctrl+Shift+W", "Close the tab"),
            ("Alt+Shift+← / →", "Previous / next tab (also while typing)"),
            ("Drag a tab", "Reorder it; onto another workspace in the panel: move it there (its profile then applies)"),
            ("Alt+Shift+↑ / ↓", "Previous / next open workspace (closed ones are skipped)"),
            ("Ctrl+Shift+M", "Chat / Native view of a Claude tab"),
            ("Ctrl+F / Ctrl+Shift+F", "Find: chat / terminal"),
            ("Ctrl+G / Ctrl+Shift+G", "Go to line: chat / terminal"),
            ("Ctrl+\\", "Split the tab: a shell beside it (again: close the split)"),
            ("Enter", "Resume a stopped tab (no field focused)"),
            ("Ctrl+Shift+P", "Command palette"),
            ("Ctrl+,", "Settings"),
            ("Ctrl+= / Ctrl+- / Ctrl+0", "Zoom in / out / back to the default"),
        ],
    ),
    (
        "Chat input",
        &[
            ("Enter / Shift+Enter", "Send / new line"),
            ("Esc", "Stop Claude's turn (closes a peek first)"),
            ("Esc Esc · /rewind", "Rewind: restore the conversation or code to before a message (Esc Esc with an empty input)"),
            ("Shift+Tab", "Next permission mode"),
            ("Alt+P", "Model and effort picker"),
            ("/  @", "Commands and aliases / files of the tab's folder"),
            ("Tab", "Take the grey completion (terms from this chat)"),
            ("Ctrl+V", "Paste text, or an image as an attachment"),
            ("Ctrl+Z / Ctrl+Y", "Undo / redo"),
            ("Ctrl+Backspace / Ctrl+Delete", "Delete a word"),
            ("1–9, ↑ ↓, Enter, Esc", "Answer the card above the input"),
            ("Hold Space · mic button", "Voice: talk, let go (or click again) to stop; the words go in at the cursor"),
            ("Esc while listening", "Stop; what you said stays in the input"),
        ],
    ),
    (
        "Selection and copy",
        &[
            ("Drag", "Select text; double-click a word, triple-click a line"),
            ("Ctrl+drag", "Select a rectangle"),
            ("Ctrl+right-drag", "Select with a lasso"),
            ("Shift + any of these", "Add another piece"),
            ("Ctrl+C / Ctrl+Shift+C", "Copy: chat / terminal"),
            ("Ctrl+Shift+V, Shift+Insert", "Paste into a terminal"),
            ("Right-click a selection", "Copy, Pin, Paste as input"),
            ("Click a link", "URL, folder, file:line peek; text files (.md, .txt, code…) in the viewer"),
        ],
    ),
    ("Panels", &[("Ctrl+Shift+E", "Workspace panel"), ("Ctrl+Alt+B", "Sidebar"), ("Ctrl+Shift+B", "Side quest"), ("?", "This guide")]),
];

/// The Guide modal (max 88% of the window high), its list scrolling.
pub fn view(window_height: f32) -> Element<'static, Message> {
    let head = Font { weight: Weight::Bold, ..UI_FONT };
    let mut col = column![].spacing(6);
    for (i, (group, rows)) in GUIDE.iter().enumerate() {
        if i > 0 {
            col = col.push(Space::new().height(8));
        }
        col = col.push(text(group.to_uppercase()).size(10).font(head).color(p().dim));
        for (keys, what) in *rows {
            col = col.push(
                row![
                    text(*keys).size(12).font(FONT).color(p().strong).width(230),
                    text(*what).size(12.5).color(p().muted).width(Length::Fill)
                ]
                .spacing(12),
            );
        }
    }
    // The title band and the button row take about 170 px.
    let body = container(scrollable(col).spacing(6)).max_height((window_height * 0.88 - 170.0).max(120.0));
    modal::sized(780.0, "Guide".into(), body.into(), vec![modal::action("Close", Message::Cancel, modal::Kind::Primary)])
}
