//! The Assets panel: Images, Docs and Links, each for this tab, this workspace or all (the icons in
//! the search box). Images show as thumbnails (a wrapping grid, tiles at most `TILE_MAX` wide),
//! a list or details; Docs and Links as a list or details. On hover an item shows a red × at its
//! top right (it asks right there) and Save (Copy for a link) at its bottom right. Select (top
//! left) ticks several, to drag into the chat together, add or remove them.
use super::*;
use crate::icons::{self, Icon};
use iced::widget::{column, row};

/// A thumbnail's widest; tiles fill the row up to it, then another column starts.
const TILE_MAX: f32 = 120.0;
const TILE_GAP: f32 = 6.0;
/// The body's padding plus `side`'s: what the panel's width loses before the tiles.
const BODY_PAD: f32 = 26.0;

/// The panel's lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AssetTab {
    #[default]
    Images,
    Docs,
    Links,
}

impl AssetTab {
    pub const ALL: [AssetTab; 3] = [AssetTab::Images, AssetTab::Docs, AssetTab::Links];

    fn label(self) -> &'static str {
        match self {
            AssetTab::Images => "Images",
            AssetTab::Docs => "Docs",
            AssetTab::Links => "Links",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            AssetTab::Images => "images",
            AssetTab::Docs => "docs",
            AssetTab::Links => "links",
        }
    }

    pub fn of(kind: AssetKind) -> AssetTab {
        match kind {
            AssetKind::Image => AssetTab::Images,
            AssetKind::File => AssetTab::Docs,
            AssetKind::Link => AssetTab::Links,
        }
    }
}

/// How a list is drawn. Docs and Links have no thumbnails (Thumbs reads as List there).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    #[default]
    Thumbs,
    List,
    Details,
}

impl View {
    pub fn key(self) -> &'static str {
        match self {
            View::Thumbs => "thumbs",
            View::List => "list",
            View::Details => "details",
        }
    }

    pub fn from_key(s: &str) -> Option<View> {
        [View::Thumbs, View::List, View::Details].into_iter().find(|v| v.key() == s)
    }

    fn icon(self) -> (Icon, &'static str) {
        match self {
            View::Thumbs => (Icon::Grid, "Thumbnails"),
            View::List => (Icon::List, "List"),
            View::Details => (Icon::Details, "Details"),
        }
    }
}

/// What the app knows of an asset's file, read off the UI thread (`Ctx::info`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AssetInfo {
    pub bytes: Option<u64>,
    /// An image's pixels, width × height.
    pub dims: Option<(u32, u32)>,
    /// The file's last change (Unix seconds).
    pub modified: Option<u64>,
}

#[derive(Debug, Clone)]
pub enum AssetMsg {
    Scope(Scope),
    Search(String),
    Tab(AssetTab),
    View(View),
    /// Pressed (a drag may start: Effect::DragAssets) and released: on the same one, a click
    /// (open it; while selecting, tick it).
    Press(usize),
    Release(usize),
    /// The red ×: asks on the item; Confirm removes.
    Remove(usize),
    ConfirmRemove(usize),
    CancelRemove,
    /// Save to project (an image or doc): a name box on the item.
    Save(usize),
    SaveName(String),
    SaveGo,
    SaveCancel,
    /// A link's address to the clipboard.
    Copy(usize),
    Open(usize),
    /// Select on / off; tick one; tick all shown / none.
    Select,
    Tick(usize),
    TickAll(bool),
    /// The ticked ones into the chat (as a drop there would).
    AddTicked,
    /// Docs' "In the project" file `k` (of `Ctx::project`): opens in the viewer.
    ProjectDoc(usize),
    /// Remove the ticked ones: asks in the bar first.
    RemoveTicked,
    ConfirmRemoveTicked,
}

impl Sidebar {
    /// The assets the switch and search let through, in every list, newest first, with their
    /// indices in `Ctx::assets`.
    pub(super) fn assets(&self, ctx: &Ctx<'_>) -> Vec<(usize, Asset)> {
        let q = self.assets_search.trim().to_lowercase();
        let mut out: Vec<(usize, Asset)> = ctx
            .assets
            .iter()
            .enumerate()
            .filter_map(|(i, v)| Some((i, Asset::from_value(v)?)))
            .filter(|(_, a)| a.listed() && a.origin.shown(self.assets_scope, ctx.here) && a.matches(&q))
            .collect();
        out.reverse();
        out
    }

    /// The shown workspace's docs the search lets through: (index in `Ctx::project`, path).
    pub(super) fn project_docs<'c>(&self, ctx: &Ctx<'c>) -> Vec<(usize, &'c str)> {
        let q = self.assets_search.trim().to_lowercase();
        let Some((_, files)) = ctx.project else { return Vec::new() };
        files.iter().enumerate().filter(|(_, f)| q.is_empty() || f.to_lowercase().contains(&q)).map(|(k, f)| (k, f.as_str())).collect()
    }

    /// The open list's assets (of `assets`).
    pub(super) fn shown_assets(&self, ctx: &Ctx<'_>) -> Vec<(usize, Asset)> {
        self.assets(ctx).into_iter().filter(|(_, a)| AssetTab::of(a.kind) == self.assets_tab).collect()
    }

    /// The open list's view (Docs and Links: List or Details).
    pub(super) fn view_mode(&self) -> View {
        match self.assets_tab {
            AssetTab::Images => self.image_view,
            AssetTab::Docs if self.doc_view == View::Thumbs => View::List,
            AssetTab::Docs => self.doc_view,
            AssetTab::Links if self.link_view == View::Thumbs => View::List,
            AssetTab::Links => self.link_view,
        }
    }

    /// The assets a drag or Add takes: the ticked ones when `i` is one of them, else `i`.
    fn carried(&self, ctx: &Ctx<'_>, i: usize) -> Vec<Asset> {
        let ids: Vec<usize> = if self.selecting && self.ticked.contains(&i) { self.ticked.clone() } else { vec![i] };
        ids.into_iter().filter_map(|j| ctx.assets.get(j).and_then(Asset::from_value)).collect()
    }

    pub(super) fn asset_update(&mut self, msg: AssetMsg, ctx: &Ctx<'_>) -> Effect {
        match msg {
            AssetMsg::Scope(sc) => {
                self.assets_scope = sc;
                self.ticked.clear();
                Effect::None
            }
            AssetMsg::Search(q) => {
                self.assets_search = q;
                Effect::None
            }
            AssetMsg::Tab(t) => {
                self.assets_tab = t;
                (self.deleting, self.saving, self.hover, self.ask_ticked) = (None, None, None, false);
                self.ticked.clear();
                Effect::Persist
            }
            AssetMsg::View(v) => {
                match self.assets_tab {
                    AssetTab::Images => self.image_view = v,
                    AssetTab::Docs => self.doc_view = v,
                    AssetTab::Links => self.link_view = v,
                }
                Effect::Persist
            }
            AssetMsg::Press(i) => {
                self.asset_pressed = Some(i);
                let carry = self.carried(ctx, i);
                if carry.is_empty() { Effect::None } else { Effect::DragAssets(carry) }
            }
            AssetMsg::Release(i) if self.asset_pressed.take() == Some(i) => {
                if self.selecting {
                    self.asset_update(AssetMsg::Tick(i), ctx)
                } else {
                    self.asset_update(AssetMsg::Open(i), ctx)
                }
            }
            AssetMsg::Release(_) => Effect::None,
            AssetMsg::Remove(i) => {
                (self.deleting, self.saving) = (Some(i), None);
                Effect::None
            }
            AssetMsg::CancelRemove => {
                self.deleting = None;
                self.ask_ticked = false;
                Effect::None
            }
            AssetMsg::ConfirmRemove(i) => {
                (self.deleting, self.hover) = (None, None);
                self.ticked.clear();
                remove_assets(ctx, &[i])
            }
            AssetMsg::Save(i) => {
                let Some(a) = ctx.assets.get(i).and_then(Asset::from_value) else { return Effect::None };
                let name = asset_file(&a.source).and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned())).unwrap_or_default();
                (self.saving, self.deleting) = (Some(AssetSave { asset: i, name, error: None }), None);
                Effect::FocusAssetName
            }
            AssetMsg::SaveName(n) => {
                if let Some(sv) = &mut self.saving {
                    (sv.name, sv.error) = (n, None);
                }
                Effect::None
            }
            AssetMsg::SaveGo => {
                let Some(sv) = &mut self.saving else { return Effect::None };
                match save_asset(ctx, sv.asset, sv.name.trim()) {
                    Ok(e) => {
                        (self.saving, self.hover) = (None, None);
                        e
                    }
                    Err(why) => {
                        sv.error = Some(why);
                        Effect::FocusAssetName
                    }
                }
            }
            AssetMsg::SaveCancel => {
                self.saving = None;
                Effect::None
            }
            AssetMsg::Copy(i) => match ctx.assets.get(i).and_then(Asset::from_value) {
                Some(Asset { source: Source::Url(u), .. }) => Effect::Copy(u),
                _ => Effect::None,
            },
            AssetMsg::Open(i) => open_asset(ctx, i),
            AssetMsg::ProjectDoc(k) => {
                let Some((root, files)) = ctx.project else { return Effect::None };
                let Some(rel) = files.get(k) else { return Effect::None };
                match open::path_action(&root.join(rel).to_string_lossy(), root) {
                    open::Action::Refused(why) => Effect::Toast { title: "Can't open it".into(), body: why },
                    a => Effect::Open(a),
                }
            }
            AssetMsg::Select => {
                self.selecting = !self.selecting;
                self.ticked.clear();
                (self.ask_ticked, self.deleting, self.saving) = (false, None, None);
                Effect::None
            }
            AssetMsg::Tick(i) => {
                self.selecting = true;
                self.ask_ticked = false;
                match self.ticked.iter().position(|&j| j == i) {
                    Some(n) => {
                        self.ticked.remove(n);
                    }
                    None => self.ticked.push(i),
                }
                Effect::None
            }
            AssetMsg::TickAll(all) => {
                self.ticked = if all { self.shown_assets(ctx).into_iter().map(|(i, _)| i).collect() } else { Vec::new() };
                self.ask_ticked = false;
                Effect::None
            }
            AssetMsg::AddTicked => {
                let mut ids = self.ticked.clone();
                ids.sort_unstable();
                let list: Vec<Asset> = ids.into_iter().filter_map(|j| ctx.assets.get(j).and_then(Asset::from_value)).collect();
                if list.is_empty() {
                    return Effect::None;
                }
                (self.selecting, self.ask_ticked) = (false, false);
                self.ticked.clear();
                Effect::AddToChat(list)
            }
            AssetMsg::RemoveTicked => {
                self.ask_ticked = !self.ticked.is_empty();
                Effect::None
            }
            AssetMsg::ConfirmRemoveTicked => {
                let ids = std::mem::take(&mut self.ticked);
                (self.ask_ticked, self.selecting, self.hover) = (false, false, None);
                remove_assets(ctx, &ids)
            }
        }
    }

    /// The search box (scope icons in it), the lists' switch with Select and the views, the
    /// selection bar, then the open list (or a drop zone while files are dragged over the window).
    pub(super) fn assets_view<'a>(&'a self, ctx: &Ctx<'_>) -> Element<'a, Msg> {
        let wrap = |m: AssetMsg| Msg::Assets(m);
        let head = filter_head(
            "assets",
            &self.assets_search,
            |q| Msg::Assets(AssetMsg::Search(q)),
            self.assets_scope,
            |sc| Msg::Assets(AssetMsg::Scope(sc)),
            None,
        );
        let all = self.assets(ctx);
        let project = self.project_docs(ctx);
        let count = |t: AssetTab| {
            all.iter().filter(|(_, a)| AssetTab::of(a.kind) == t).count() + if t == AssetTab::Docs { project.len() } else { 0 }
        };
        let shown: Vec<(usize, Asset)> = all.iter().filter(|(_, a)| AssetTab::of(a.kind) == self.assets_tab).cloned().collect();

        // Select (top left), Images · Docs · Links, the views at the right.
        let select = {
            let (ic, c) = if self.selecting { (Icon::Ticked, p().mark) } else { (Icon::Box, p().muted) };
            tip(
                icon_button(icons::icon(ic, 14.0, c), self.selecting, wrap(AssetMsg::Select)),
                if self.selecting { "Done selecting" } else { "Select several" },
            )
        };
        let tabs = AssetTab::ALL.map(|t| {
            let cur = t == self.assets_tab;
            let n = count(t);
            let mut inner =
                row![label(t.label()).size(11.5).font(Font { weight: if cur { Weight::Bold } else { Weight::Semibold }, ..UI_FONT })]
                    .spacing(4)
                    .align_y(Alignment::Center);
            if n > 0 {
                inner = inner.push(label(n.to_string()).size(10).font(Font { weight: Weight::Semibold, ..FONT }).color(if cur {
                    p().muted
                } else {
                    p().dim
                }));
            }
            button(inner).padding([2, 7]).on_press(wrap(AssetMsg::Tab(t))).style(move |_, st| seg_style(cur, st)).into()
        });
        let views: &[View] =
            if self.assets_tab == AssetTab::Images { &[View::Thumbs, View::List, View::Details] } else { &[View::List, View::Details] };
        let mode = self.view_mode();
        let view_buttons = views.iter().map(|&v| {
            let (ic, name) = v.icon();
            let cur = v == mode;
            tip(icon_button(icons::icon(ic, 13.0, if cur { p().strong } else { p().dim }), cur, wrap(AssetMsg::View(v))), name)
        });
        let bar = row![select, row(tabs).spacing(1), Space::new().width(Length::Fill), row(view_buttons).spacing(1)]
            .spacing(6)
            .align_y(Alignment::Center);
        let mut top = column![head, container(bar).padding(Padding { top: 2.0, right: 12.0, bottom: 4.0, left: 10.0 }).clip(true)];

        // Selecting: what's ticked and what to do with it; removing asks right here.
        if self.selecting {
            let n = self.ticked.len();
            let line: Element<'a, Msg> = if self.ask_ticked {
                row![
                    label(format!("Remove {n} from Assets? Your own files stay.")).size(11.5).color(p().text).width(Length::Fill),
                    danger_button("Remove", wrap(AssetMsg::ConfirmRemoveTicked)),
                    small_button("Cancel", wrap(AssetMsg::CancelRemove)),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into()
            } else {
                let every = !shown.is_empty() && shown.iter().all(|(i, _)| self.ticked.contains(i));
                let what = if n == 0 { "Click items to tick them".to_owned() } else { format!("{n} selected") };
                let mut r = row![
                    label(what)
                        .size(11.5)
                        .font(Font { weight: Weight::Semibold, ..UI_FONT })
                        .color(if n == 0 { p().dim } else { p().strong })
                        .width(Length::Fill)
                ]
                .spacing(4)
                .align_y(Alignment::Center);
                if n > 0 {
                    r = r
                        .push(small_button("Add to chat", wrap(AssetMsg::AddTicked)))
                        .push(small_button("Remove", wrap(AssetMsg::RemoveTicked)));
                }
                r.push(small_button(if every { "None" } else { "All" }, wrap(AssetMsg::TickAll(!every)))).into()
            };
            top = top.push(container(container(line).padding([4, 8]).style(|_| rounded(p().element, shape().control))).padding(Padding {
                top: 0.0,
                right: 12.0,
                bottom: 4.0,
                left: 14.0,
            }));
        }

        // Docs: the project's own files under what the chats used.
        let in_project =
            (self.assets_tab == AssetTab::Docs && !project.is_empty()).then(|| self.project_view(ctx, &project, !shown.is_empty()));
        let body: Element<'a, Msg> = match in_project {
            Some(p) if shown.is_empty() => p,
            _ if shown.is_empty() => side(empty(match (self.assets_tab, self.assets_search.trim().is_empty(), self.assets_scope) {
                (_, false, _) => "Nothing matches.",
                (AssetTab::Images, _, Scope::Tab) => "Images this tab's chat used or made show here. Drop or paste (Ctrl+V) one to add it.",
                (AssetTab::Docs, _, Scope::Tab) => {
                    "Documents, video and audio this tab's chat used or made show here, and the project's own docs. Drop a file to add it."
                }
                (AssetTab::Links, _, Scope::Tab) => {
                    "Pages Claude fetched and links in this tab's chat show here. Paste a link (Ctrl+V) to add it."
                }
                (_, _, Scope::Workspace) => "Nothing in this workspace yet.",
                (_, _, Scope::All) => "Nothing here yet.",
            })),
            in_project => {
                let list: Element<'a, Msg> = match mode {
                    View::Thumbs => self.thumbs_view(ctx, &shown),
                    View::List | View::Details => {
                        column(shown.iter().map(|(i, a)| self.row_view(ctx, *i, a, mode == View::Details))).into()
                    }
                };
                match in_project {
                    Some(p) => column![list, p].into(),
                    None => list,
                }
            }
        };
        let body = panel_body(body);
        let body: Element<'a, Msg> = if ctx.files_hovering { iced::widget::stack![body, drop_zone()].into() } else { body };
        column![top, body].height(Length::Fill).into()
    }

    /// Thumbnails: rows of tiles as wide as fit, each at most TILE_MAX; the name under each.
    fn thumbs_view<'a>(&'a self, ctx: &Ctx<'_>, shown: &[(usize, Asset)]) -> Element<'a, Msg> {
        let width = (self.width - BODY_PAD).max(40.0);
        let cols = (((width + TILE_GAP) / (TILE_MAX + TILE_GAP)).ceil() as usize).max(1);
        let tile_w = (width - TILE_GAP * (cols - 1) as f32) / cols as f32;
        let tile_h = (tile_w * 0.72).round();
        let mut grid = column![].spacing(TILE_GAP + 2.0);
        for chunk in shown.chunks(cols) {
            let mut r = row![].spacing(TILE_GAP);
            for (i, a) in chunk {
                r = r.push(container(self.tile(ctx, *i, a, tile_w, tile_h)).width(Length::Fill));
            }
            for _ in chunk.len()..cols {
                r = r.push(Space::new().width(Length::Fill));
            }
            grid = grid.push(r);
        }
        side(container(grid).padding(Padding { top: 2.0, bottom: 6.0, ..Padding::ZERO }))
    }

    /// One thumbnail: the picture (× and Save on hover, a tick box while selecting), its name
    /// under it. Removing and saving ask on the tile itself.
    fn tile<'a>(&'a self, ctx: &Ctx<'_>, i: usize, a: &Asset, w: f32, h: f32) -> Element<'a, Msg> {
        let wrap = |m: AssetMsg| Msg::Assets(m);
        let ticked = self.ticked.contains(&i);
        let picture: Element<'a, Msg> = match ctx.thumbs.get(&thumb_key(&a.source)) {
            Some(img) => iced::widget::image(img.clone())
                .content_fit(iced::ContentFit::Cover)
                .width(Length::Fill)
                .height(h)
                .border_radius((shape().control - 1.0).max(0.0))
                .into(),
            None => container(icons::icon(Icon::Page, 18.0, p().dim)).center_x(Length::Fill).center_y(h).into(),
        };
        let edge = if ticked { p().mark } else { p().border_hi };
        let framed = container(picture)
            .width(Length::Fill)
            .height(h + 2.0)
            .padding(1)
            .clip(true)
            .style(move |_| bordered(p().element, edge, shape().control));
        let mut layers = iced::widget::Stack::new().push(framed);
        let asking = self.deleting == Some(i);
        let saving = self.saving.as_ref().filter(|s| s.asset == i);
        if asking {
            let ask =
                column![danger_button("Remove", wrap(AssetMsg::ConfirmRemove(i))), small_button("Cancel", wrap(AssetMsg::CancelRemove))]
                    .spacing(4)
                    .align_x(Alignment::Center);
            layers = layers.push(
                container(ask).center_x(Length::Fill).center_y(h + 2.0).style(|_| rounded(Color { a: 0.88, ..p().panel }, shape().control)),
            );
        } else if let Some(sv) = saving {
            let input = text_input("file name", &sv.name)
                .id(ASSET_NAME_ID)
                .on_input(|n| Msg::Assets(AssetMsg::SaveName(n)))
                .on_submit(wrap(AssetMsg::SaveGo))
                .size(11)
                .font(FONT)
                .padding(3)
                .style(input_style);
            let form = column![
                input,
                row![small_button("Save", wrap(AssetMsg::SaveGo)), small_button("Cancel", wrap(AssetMsg::SaveCancel))].spacing(2)
            ]
            .spacing(4)
            .padding(5);
            layers = layers.push(
                container(form)
                    .width(Length::Fill)
                    .height(h + 2.0)
                    .align_y(Alignment::Center)
                    .style(|_| rounded(Color { a: 0.92, ..p().panel }, shape().control)),
            );
        } else if self.selecting {
            let (ic, c) = if ticked { (Icon::Ticked, p().mark) } else { (Icon::Box, Color::WHITE) };
            let tick = container(icons::icon(ic, 15.0, c)).padding(1).style(|_| rounded(Color { a: 0.55, ..Color::BLACK }, 4.0));
            layers = layers.push(container(tick).padding(4));
        } else if self.hover == Some(i) {
            layers = layers.push(container(remove_box(wrap(AssetMsg::Remove(i)))).align_right(Length::Fill).padding(4));
            layers =
                layers.push(container(chip("Save", wrap(AssetMsg::Save(i)))).align_right(Length::Fill).align_bottom(h + 2.0).padding(4));
        }
        let chars = ((w / 6.0) as usize).max(4);
        let caption: Element<'a, Msg> = match saving.and_then(|s| s.error.clone()) {
            Some(e) => label(ellipsize_end(&e, chars)).size(10.5).color(p().err).wrapping(text::Wrapping::None).into(),
            None => label(ellipsize_end(&display_name(a), chars))
                .size(10.5)
                .font(Font { weight: Weight::Semibold, ..UI_FONT })
                .color(if ticked { p().strong } else { p().muted })
                .wrapping(text::Wrapping::None)
                .into(),
        };
        let face = column![layers, caption].spacing(3);
        // The tile presses and releases (a click opens or ticks it; a press that moves drags it),
        // except while its question or name box is open.
        let face: Element<'a, Msg> = if asking || saving.is_some() {
            face.into()
        } else {
            mouse_area(face)
                .on_press(wrap(AssetMsg::Press(i)))
                .on_release(wrap(AssetMsg::Release(i)))
                .interaction(mouse::Interaction::Pointer)
                .into()
        };
        mouse_area(face).on_enter(Msg::Hover(i, true)).on_exit(Msg::Hover(i, false)).into()
    }

    /// Docs' "In the project": the shown workspace's docs (`Ctx::project`), looked for again when
    /// the list shows, the window comes back, and every few seconds while it shows, so a file a
    /// git pull brought appears. A click opens one in the viewer. `below`: under the chats' docs.
    fn project_view<'a>(&'a self, ctx: &Ctx<'_>, files: &[(usize, &str)], below: bool) -> Element<'a, Msg> {
        let folder = ctx.project.and_then(|(r, _)| r.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let head = container(item_meta(format!("In the project · {folder}"))).padding(Padding {
            top: if below { 12.0 } else { 0.0 },
            bottom: 4.0,
            ..Padding::ZERO
        });
        let mut list = column![side(head)];
        let cols = self.text_cols().saturating_sub(5);
        for &(k, rel) in files {
            let (dir, name) = match rel.rsplit_once('/') {
                Some((d, n)) => (format!("{d}/"), n),
                None => (String::new(), rel),
            };
            let room = cols.saturating_sub(((dir.chars().count() as f32 * 6.0 + 8.0) / ITEM_ADVANCE).ceil() as usize);
            let line = row![
                icons::icon(Icon::Page, 14.0, p().muted),
                container(label(ellipsize_start(name, room)).size(11.5).font(FONT).color(p().text).wrapping(text::Wrapping::None))
                    .width(Length::Fill)
                    .clip(true),
                label(dir).size(10.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().dim).wrapping(text::Wrapping::None),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            let face = button(container(line).padding([5, 0]).width(Length::Fill))
                .padding([0.0, shape().inset])
                .width(Length::Fill)
                .on_press(Msg::Assets(AssetMsg::ProjectDoc(k)))
                .style(|_, st| pill_hover(button::Style { text_color: p().text, ..button::Style::default() }, st));
            list = list.push(face).push(side(hline(p().hair)));
        }
        list.into()
    }

    /// A list or details row: a small picture or icon, the name, where it came from (details:
    /// also when, the size and the path). Hover: × at the top right, Save (a link: Copy) at the
    /// bottom right.
    fn row_view<'a>(&'a self, ctx: &Ctx<'_>, i: usize, a: &Asset, details: bool) -> Element<'a, Msg> {
        let wrap = |m: AssetMsg| Msg::Assets(m);
        let ticked = self.ticked.contains(&i);
        let hovered = self.hover == Some(i);
        let size = if details { (56.0, 42.0) } else { (22.0, 22.0) };
        let picture: Element<'a, Msg> = match (&a.kind, ctx.thumbs.get(&thumb_key(&a.source))) {
            (AssetKind::Image, Some(img)) => container(
                iced::widget::image(img.clone()).content_fit(iced::ContentFit::Cover).width(size.0).height(size.1).border_radius(3.0),
            )
            .style(|_| bordered(p().element, p().border_hi, 4.0))
            .padding(1)
            .into(),
            (kind, _) => {
                let ic = match kind {
                    AssetKind::Link => Icon::Link,
                    _ => Icon::Page,
                };
                let big = if details { 20.0 } else { 14.0 };
                container(icons::icon(ic, big, if *kind == AssetKind::Link { p().link } else { p().muted }))
                    .center_x(size.0 + 2.0)
                    .center_y(size.1 + 2.0)
                    .style(move |_| if details { bordered(p().element, p().border_hi, 4.0) } else { container::Style::default() })
                    .into()
            }
        };
        let from = a.from().to_owned();
        let cols = self.text_cols().saturating_sub(if details { 10 } else { 5 });
        let name = display_name(a);
        let name_color = if a.kind == AssetKind::Link { p().link } else { p().text };
        let info = ctx.info.get(&thumb_key(&a.source)).copied().unwrap_or_default();
        let saving = self.saving.as_ref().filter(|s| s.asset == i);
        let text_part: Element<'a, Msg> = if self.deleting == Some(i) {
            row![
                label("Remove from Assets?").size(11.5).color(p().text).width(Length::Fill).wrapping(text::Wrapping::None),
                danger_button("Remove", wrap(AssetMsg::ConfirmRemove(i))),
                small_button("Cancel", wrap(AssetMsg::CancelRemove)),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into()
        } else if let Some(sv) = saving {
            let input = text_input("file name", &sv.name)
                .id(ASSET_NAME_ID)
                .on_input(|n| Msg::Assets(AssetMsg::SaveName(n)))
                .on_submit(wrap(AssetMsg::SaveGo))
                .size(11.5)
                .font(FONT)
                .padding(3)
                .style(input_style);
            let mut c = column![
                row![input, small_button("Save", wrap(AssetMsg::SaveGo)), small_button("Cancel", wrap(AssetMsg::SaveCancel))]
                    .spacing(3)
                    .align_y(Alignment::Center)
            ]
            .spacing(2);
            if let Some(e) = &sv.error {
                c = c.push(label(e.clone()).size(10.5).color(p().err));
            }
            c.into()
        } else if details {
            let when = if a.time > 0 { Some(a.time) } else { info.modified };
            let mut facts: Vec<String> = Vec::new();
            if let Some(t) = when {
                facts.push(day_time(t as i64, ctx.clock));
            }
            if let Some((w, h)) = info.dims {
                facts.push(format!("{w}×{h}"));
            }
            if let Some(b) = info.bytes {
                facts.push(bytes(b));
            }
            let first = [from.as_str(), a.tab.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            let mut c = column![
                label(ellipsize_end(&name, cols))
                    .size(12)
                    .font(Font { weight: Weight::Semibold, ..UI_FONT })
                    .color(name_color)
                    .wrapping(text::Wrapping::None)
            ]
            .spacing(1);
            if !first.is_empty() {
                c = c.push(item_meta(ellipsize_end(&first, cols + 4)));
            }
            if !facts.is_empty() {
                c = c.push(item_meta(facts.join(" · ")));
            }
            if let Some(path) = asset_file(&a.source).filter(|_| a.kind != AssetKind::Link && !matches!(a.source, Source::Image(_))) {
                c = c.push(
                    label(ellipsize_start(&tilde(&path), cols + 4)).size(10.5).font(FONT).color(p().dim).wrapping(text::Wrapping::None),
                );
            }
            c.into()
        } else {
            let room = cols.saturating_sub(((from.chars().count() as f32 * 6.0 + 8.0) / ITEM_ADVANCE).ceil() as usize);
            row![
                container(
                    label(if a.kind == AssetKind::File { ellipsize_start(&name, room) } else { ellipsize_end(&name, room) })
                        .size(11.5)
                        .font(FONT)
                        .color(name_color)
                        .wrapping(text::Wrapping::None)
                )
                .width(Length::Fill)
                .clip(true),
                label(from).size(10.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().dim).wrapping(text::Wrapping::None),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        };
        let mut lead = row![].spacing(6).align_y(Alignment::Center);
        if self.selecting {
            let (ic, c) = if ticked { (Icon::Ticked, p().mark) } else { (Icon::Box, p().muted) };
            lead = lead.push(icons::icon(ic, 14.0, c));
        }
        let face = row![lead.push(picture), container(text_part).width(Length::Fill)].spacing(8).align_y(if details {
            Alignment::Start
        } else {
            Alignment::Center
        });
        let busy = self.deleting == Some(i) || saving.is_some();
        let face: Element<'a, Msg> = if busy {
            container(face).padding([5, 0]).width(Length::Fill).into()
        } else {
            mouse_area(container(face).padding([5, 0]).width(Length::Fill))
                .on_press(wrap(AssetMsg::Press(i)))
                .on_release(wrap(AssetMsg::Release(i)))
                .interaction(mouse::Interaction::Pointer)
                .into()
        };
        let mut layers = iced::widget::Stack::new().push(face);
        if hovered && !busy && !self.selecting {
            let act = if a.kind == AssetKind::Link { chip("Copy", wrap(AssetMsg::Copy(i))) } else { chip("Save", wrap(AssetMsg::Save(i))) };
            if details {
                layers = layers.push(
                    container(remove_box(wrap(AssetMsg::Remove(i))))
                        .align_right(Length::Fill)
                        .padding(Padding { top: 5.0, ..Padding::ZERO }),
                );
                layers = layers.push(
                    container(act).align_right(Length::Fill).align_bottom(Length::Fill).padding(Padding { bottom: 5.0, ..Padding::ZERO }),
                );
            } else {
                let both = container(row![act, remove_box(wrap(AssetMsg::Remove(i)))].spacing(4).align_y(Alignment::Center))
                    .padding(Padding { left: 6.0, ..Padding::ZERO })
                    .style(|_| fill(bar_bg()));
                layers = layers.push(container(both).align_right(Length::Fill).center_y(Length::Fill));
            }
        }
        let row_el = mouse_area(layers).on_enter(Msg::Hover(i, true)).on_exit(Msg::Hover(i, false));
        let lit = (hovered && !busy) || ticked;
        column![pill(row_el, lit), side(hline(p().hair))].into()
    }
}

/// Opens asset `i`: an image in the viewer and annotator, a link in the browser, a text file in
/// throbac's viewer, another document in its app. An image, or a copy saved from the annotator with its marks,
/// opens in the annotator, which sends to the tab the asset came from.
fn open_asset(ctx: &Ctx<'_>, i: usize) -> Effect {
    let cwd = ctx.tab.map_or(Path::new("/"), |t| t.cwd);
    match Asset::from_value(ctx.assets.get(i).unwrap_or(&Value::Null)) {
        Some(Asset { source: Source::Path(p), kind, name, origin, .. })
            if (kind == AssetKind::Image && Sidebar::image_file(&p)) || crate::annotate::is_marks_file(&p) =>
        {
            let name = if name.is_empty() { p.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()) } else { name };
            Effect::Annotate { path: Some(cwd.join(&p)), image: None, name, tab: origin.tab_id }
        }
        Some(Asset { source: Source::Image(id), name, origin, .. }) => {
            Effect::Annotate { path: None, image: Some(id), name, tab: origin.tab_id }
        }
        Some(Asset { source: Source::Url(u), .. }) => Effect::Open(open::Action::Url(u)),
        Some(Asset { source: Source::Path(p), .. }) => match open::path_action(&p.to_string_lossy(), cwd) {
            open::Action::Refused(why) => Effect::Toast { title: "Can't open it".into(), body: why },
            a => Effect::Open(a),
        },
        None => Effect::None,
    }
}

/// Takes assets `ids` off the list. throbac's own copies (in `assets_dir`, used by no other
/// entry) are deleted; the user's files, project files and the image store are never touched.
pub(super) fn remove_assets(ctx: &Ctx, ids: &[usize]) -> Effect {
    let mut list = ctx.assets.to_vec();
    let mut ids: Vec<usize> = ids.iter().copied().filter(|&i| i < list.len()).collect();
    if ids.is_empty() {
        return Effect::None;
    }
    ids.sort_unstable();
    ids.dedup();
    let gone: Vec<Value> = ids.iter().rev().map(|&i| list.remove(i)).collect();
    for g in gone {
        if let Some(Asset { source: Source::Path(p), .. }) = Asset::from_value(&g)
            && termcode_chat::assets::own(&p, ctx.assets_dir)
            && !list.iter().filter_map(Asset::from_value).any(|a| a.source == Source::Path(p.clone()))
            && let Err(e) = std::fs::remove_file(&p)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Effect::Toast { title: "Couldn't remove it".into(), body: format!("{}: {e}", p.display()) };
        }
    }
    Effect::SaveAssets(list)
}

/// The name shown: a link without its scheme and "www.", a file its name (or path), an image its
/// label.
pub(super) fn display_name(a: &Asset) -> String {
    match &a.source {
        Source::Url(u) => {
            let s = u.split_once("://").map_or(u.as_str(), |(_, r)| r);
            let s = s.strip_prefix("www.").unwrap_or(s);
            s.trim_end_matches('/').to_owned()
        }
        Source::Path(p) if a.name.is_empty() => p.to_string_lossy().into_owned(),
        Source::Image(id) if a.name.is_empty() => id.clone(),
        _ => a.name.clone(),
    }
}

/// "245 KB", "1.2 MB".
pub(super) fn bytes(n: u64) -> String {
    match n {
        0..1_000 => format!("{n} B"),
        1_000..1_000_000 => format!("{} KB", n / 1_000),
        1_000_000..10_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{} MB", n / 1_000_000),
    }
}

/// "14:05" today, "Dec 1, 14:05" another day, in local time.
pub(crate) fn day_time(t: i64, clock: Clock) -> String {
    let now = usage::now();
    let day = |t: i64| (t + usage::local_offset(t)).div_euclid(86_400);
    if day(t) == day(now) {
        return hhmm(t, clock);
    }
    let (_, m, d) = civil(day(t));
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{} {d}, {}", MONTHS[(m - 1) as usize], hhmm(t, clock))
}

/// Days since 1970-01-01 as (year, month 1–12, day 1–31) (Howard Hinnant's civil_from_days).
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// While files are dragged over the window: the panel says it takes them.
fn drop_zone<'a>() -> Element<'a, Msg> {
    let inner = column![
        icons::icon(Icon::Drop, 28.0, p().mark),
        label("Drop here to add to Assets").size(12.5).font(Font { weight: Weight::Semibold, ..UI_FONT }).color(p().strong)
    ]
    .spacing(8)
    .align_x(Alignment::Center);
    let zone = container(inner).center_x(Length::Fill).center_y(Length::Fill).style(|_| container::Style {
        background: Some(Background::Color(Color { a: 0.9, ..p().panel })),
        border: Border { color: p().mark, width: 2.0, radius: shape().surface.into() },
        ..Default::default()
    });
    container(zone).padding(8).width(Length::Fill).height(Length::Fill).into()
}

/// The red remove box: a white × on red, in every theme.
fn remove_box<'a>(on: Msg) -> Element<'a, Msg> {
    let tip_text = "Remove from Assets";
    tip(
        button(icons::icon(Icon::Cross, 12.0, Color::WHITE)).padding(2).on_press(on).style(|_, st| button::Style {
            background: Some(Background::Color(if st == button::Status::Hovered {
                Color::from_rgb8(0xe8, 0x4f, 0x4f)
            } else {
                Color::from_rgb8(0xd0, 0x3b, 0x3b)
            })),
            border: Border { radius: 4.0.into(), ..Border::default() },
            ..Default::default()
        }),
        tip_text,
    )
}

/// A small raised button on an item (Save, Copy).
fn chip<'a>(s: &'a str, on: Msg) -> Element<'a, Msg> {
    button(label(s).size(10.5).font(Font { weight: Weight::Semibold, ..UI_FONT }))
        .padding([1, 7])
        .on_press(on)
        .style(|_, st| button::Style {
            background: Some(Background::Color(if st == button::Status::Hovered { p().hover } else { p().element })),
            text_color: p().strong,
            border: Border { color: p().border_hi, width: 1.0, radius: shape().control.into() },
            ..Default::default()
        })
        .into()
}

/// A confirming button in red text (Remove).
fn danger_button<'a>(s: &'a str, on: Msg) -> Element<'a, Msg> {
    button(label(s).size(10.5).font(Font { weight: Weight::Bold, ..UI_FONT }))
        .padding([1, 7])
        .on_press(on)
        .style(|_, st| button::Style {
            background: Some(Background::Color(if st == button::Status::Hovered {
                Color::from_rgb8(0xe8, 0x4f, 0x4f)
            } else {
                Color::from_rgb8(0xd0, 0x3b, 0x3b)
            })),
            text_color: Color::WHITE,
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..Default::default()
        })
        .into()
}

/// A segment of the Images · Docs · Links switch.
fn seg_style(cur: bool, st: button::Status) -> button::Style {
    if cur {
        button::Style {
            text_color: p().strong,
            border: Border { radius: shape().control.into(), ..Border::default() },
            ..bare(p().element)
        }
    } else {
        flat(p().panel, st)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_sizes() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_423), (2025, 12, 1));
        assert_eq!(civil(-1), (1969, 12, 31));
        assert_eq!(
            (bytes(999), bytes(245_000), bytes(1_250_000), bytes(42_000_000)),
            ("999 B".into(), "245 KB".into(), "1.2 MB".into(), "42 MB".into())
        );
        let link = Asset::link("https://www.docs.rs/iced/latest/".into(), "from Claude");
        assert_eq!(display_name(&link), "docs.rs/iced/latest");
    }
}
