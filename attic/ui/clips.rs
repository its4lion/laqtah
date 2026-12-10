//! The clips page: the whole library as a thumbnail grid with filters.
//!
//! Clicking a preview opens the readonly viewer. Editing and destructive actions live
//! in the standard actions menu. The controls are kit components; the images are the
//! thumbnails the controller generated for every clip.

use super::{App, AppRef, View};
use crate::core::contract::{ClipSummary, Command};
use gpui_kit::component::{
    button::{Button, ButtonVariant, ButtonVariants},
    checkbox::Checkbox,
    empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle},
    input::{Input, InputEvent, InputState},
    label::Label,
    menu::{DropdownMenu, PopupMenuItem},
    searchable_list::SearchableVec,
    select::{Select, SelectEvent, SelectState},
    skeleton::Skeleton,
    ActiveTheme, Disableable, IndexPath, Sizable, Size, WindowExt,
};
use gpui_kit::*;

/// How the clips can be ordered. `sorting_filter` indexes into this.
const SORTS: [&str; 4] = ["Newest first", "Oldest first", "Longest first", "Shortest first"];
/// The sentinel row of the game filter that disables filtering.
const ALL_GAMES: &str = "All games";
/// The date rows of the date filter, in order.
const DATES: [&str; 4] = ["All dates", "Today", "Last 7 days", "Last 30 days"];

/// The unix second of local midnight, going `days_back` days back. This is what the date
/// filter compares `created_at_unix` against.
fn local_midnight(days_back: u64) -> u64 {
    let now = crate::core::library::unix_seconds();
    let secs = now as libc::time_t;
    // SAFETY: localtime_r writes into the tm handed to it, no pointer is kept.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let _ = unsafe { libc::localtime_r(&secs, &mut tm) };
    now - (tm.tm_hour as u64) * 3600
        - (tm.tm_min as u64) * 60
        - tm.tm_sec as u64
        - days_back * 86_400
}

/// The games that are in the library, sorted and deduplicated.
fn distinct_games(clips: &[ClipSummary]) -> Vec<String> {
    let mut games: Vec<String> = clips
        .iter()
        .filter_map(|clip| clip.game.clone())
        .filter(|game| !game.trim().is_empty())
        .collect();
    games.sort_by_key(|game| game.to_lowercase());
    games.dedup();
    games
}

impl App {
    /// The options of the game filter, sentinel first.
    fn game_options(&self) -> Vec<String> {
        let mut options = vec![ALL_GAMES.to_string()];
        options.extend(distinct_games(&self.clips));
        options
    }

    /// The game filter's current value, or `None` for every game.
    fn filtered_game(&self, cx: &gpui_kit::App) -> Option<String> {
        let entity = self.game_filter.as_ref()?;
        let value = entity.read(cx).selected_value()?;
        (value.as_str() != ALL_GAMES).then(|| value.clone())
    }

    /// The date the filter cuts at, in unix seconds; `None` keeps every clip.
    fn date_cutoff(&self, cx: &gpui_kit::App) -> Option<u64> {
        let entity = self.date_filter.as_ref()?;
        let row = entity.read(cx).selected_index(cx)?;
        match row.row {
            1 => Some(local_midnight(0)),
            2 => Some(local_midnight(6)),
            3 => Some(local_midnight(29)),
            _ => None,
        }
    }

    /// The clips as the page shows them: filtered and ordered.
    fn visible_clips(&self, cx: &gpui_kit::App) -> Vec<ClipSummary> {
        let search = self
            .clip_search
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let game = self.filtered_game(cx);
        let date = self.date_cutoff(cx);
        let mut clips: Vec<ClipSummary> = self
            .clips
            .iter()
            .filter(|clip| match &game {
                Some(game) => clip.game.as_deref() == Some(game.as_str()),
                None => true,
            })
            .filter(|clip| date.is_none_or(|cutoff| clip.created_at_unix >= cutoff))
            .filter(|clip| {
                // The search looks into the game name and the file path.
                if search.is_empty() {
                    return true;
                }
                let haystack = match clip.game.as_deref() {
                    Some(game) => format!("{game} {}", clip.path),
                    None => clip.path.clone(),
                };
                haystack.to_lowercase().contains(&search)
            })
            .cloned()
            .collect();
        match self.sorting_filter {
            0 => clips.sort_by_key(|clip| std::cmp::Reverse(clip.created_at_unix)),
            1 => clips.sort_by_key(|clip| clip.created_at_unix),
            2 => clips.sort_by(|a, b| b.duration_seconds.total_cmp(&a.duration_seconds)),
            _ => clips.sort_by(|a, b| a.duration_seconds.total_cmp(&b.duration_seconds)),
        }
        clips
    }

    /// Whether any filter is in use, so the reset control shows up.
    fn filters_active(&self, cx: &gpui_kit::App) -> bool {
        let search = self
            .clip_search
            .as_ref()
            .map(|input| !input.read(cx).value().trim().is_empty())
            .unwrap_or(false);
        search
            || self.filtered_game(cx).is_some()
            || self.sorting_filter != 0
            || self.date_cutoff(cx).is_some()
    }

    /// Clears every filter of the clips page back to its initial value.
    fn reset_filters(&mut self, window: &mut Window, cx: &mut Context<App>) {
        self.sorting_filter = 0;
        if let Some(input) = self.clip_search.as_ref() {
            input.update(cx, |state, cx| state.replace_all("", window, cx));
        }
        if let Some(game_filter) = self.game_filter.clone() {
            game_filter.update(cx, |state, cx| {
                state.set_selected_index(Some(IndexPath::new(0)), window, cx);
            });
        }
        if let Some(date_filter) = self.date_filter.clone() {
            date_filter.update(cx, |state, cx| {
                state.set_selected_index(Some(IndexPath::new(0)), window, cx);
            });
        }
        cx.notify();
    }

    /// Builds the page controls before the first frame. The search, the date filter and the
    /// sort filter are fixed; the game filter starts from the library's emptiest set and is
    /// kept in step by `sync_game_filter` as clips arrive.
    pub(super) fn build_page_state(&mut self, window: &mut Window, cx: &mut Context<App>) {
        if self.clip_search.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search clips…"));
            cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            self.clip_search = Some(input);
        }
        if self.date_filter.is_none() {
            self.build_date_filter(window, cx);
        }
        if self.sort_filter.is_none() {
            self.build_sort_filter(window, cx);
        }
        self.sync_game_filter(window, cx);
    }

    /// Rebuilds the game filter when the set of games in the library changed, so the list
    /// always offers every game shown on the page and the selection survives rebuilds.
    pub(super) fn sync_game_filter(&mut self, window: &mut Window, cx: &mut Context<App>) {
        let key = self.game_options().join("\u{1}");
        let current_key = self.game_options_key.clone().unwrap_or_default();
        if self.game_filter.is_none() || key != current_key {
            self.build_game_filter(window, cx);
        }
    }

    fn toggle_favorite(&mut self, clip_id: String, cx: &mut Context<App>) {
        let Some(clip) = self.clips.iter_mut().find(|clip| clip.clip_id == clip_id) else { return; };
        clip.favorite = !clip.favorite;
        let favorite = clip.favorite;
        self.request(Command::SetFavorite { clip_id, favorite }, cx);
        cx.notify();
    }

    fn retry_thumbnail(&mut self, clip_id: &str, cx: &mut Context<App>) {
        if let Some(path) = self.thumbnails.remove(clip_id) {
            ImageSource::from(std::path::PathBuf::from(path)).remove_asset(cx);
        }
        self.thumbnail_errors.remove(clip_id);
        self.thumbnail_done.remove(clip_id);
        cx.notify();
    }

    /// The date dropdown; its rows are fixed, so it is only ever created once.
    fn build_date_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<App>,
    ) -> Entity<SelectState<SearchableVec<String>>> {
        static DATE_ITEMS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        let items = DATE_ITEMS.get_or_init(|| DATES.iter().map(|date| date.to_string()).collect());
        let select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(items.clone()), Some(IndexPath::new(0)), window, cx)
        });
        cx.subscribe(&select, |_, _, event: &SelectEvent<SearchableVec<String>>, cx| {
            let _ = event;
            cx.notify();
        })
        .detach();
        self.date_filter = Some(select.clone());
        select
    }

    /// The game filter for the current set of games; rebuilt only when that set changes,
    /// so the selection survives lists that only grew.
    fn build_game_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<App>,
    ) -> Entity<SelectState<SearchableVec<String>>> {
        let options = self.game_options();
        let key = options.join("\u{1}");
        let preserved = if self.game_options_key.as_deref() == Some(key.as_str()) {
            self.game_filter.as_ref().and_then(|entity| entity.read(cx).selected_index(cx))
        } else {
            None
        };
        let select =
            cx.new(|cx| SelectState::new(SearchableVec::new(options), preserved, window, cx));
        cx.subscribe(&select, |_, _, event: &SelectEvent<SearchableVec<String>>, cx| {
            let _ = event;
            cx.notify();
        })
        .detach();
        self.game_filter = Some(select.clone());
        self.game_options_key = Some(key);
        select
    }

    /// The sorting dropdown; its order is fixed, so it is only ever created once.
    fn build_sort_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<App>,
    ) -> Entity<SelectState<SearchableVec<String>>> {
        static SORT_ITEMS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        let items = SORT_ITEMS.get_or_init(|| SORTS.iter().map(|sort| sort.to_string()).collect());
        let select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(items.clone()), Some(IndexPath::new(0)), window, cx)
        });
        cx.subscribe(&select, |app, _, event: &SelectEvent<SearchableVec<String>>, cx| {
            if let SelectEvent::Confirm(Some(value)) = event {
                app.sorting_filter =
                    SORTS.iter().position(|sort| *sort == value.as_str()).unwrap_or(0);
                cx.notify();
            }
        })
        .detach();
        self.sort_filter = Some(select.clone());
        select
    }
}

/// Skeleton tiles while the first library listing is in flight: the video area
/// keeps the tiles' 16:9 shape, the two text lines hint at the tile body.
fn skeleton_gallery() -> Div {
    let mut grid = div().flex().flex_row().flex_wrap().gap_3();
    for _ in 0..4 {
        grid = grid.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .flex_1()
                .min_w_64()
                .max_w_80()
                .child(
                    div()
                        .aspect_ratio(16.0 / 9.0)
                        .overflow_hidden()
                        .rounded_lg()
                        .child(Skeleton::new().rounded_lg().h_full()),
                )
                .child(Skeleton::new().secondary().w_24())
                .child(Skeleton::new().secondary().w_16()),
        );
    }
    grid
}

/// The clips page.
pub(super) fn clips_view(state: &mut App, window: &mut Window, cx: &mut Context<App>) -> Div {
    // The controls exist from the window bootstrap; this only keeps the game filter in
    // step with the library. Their events redraw the page.
    state.sync_game_filter(window, cx);

    let visible = state.visible_clips(cx);
    let mut page = div().flex().flex_col().gap_3().w_full();

    // Every control keeps a working width: they wrap to a new line when the window is
    // narrow instead of running off the edge, and the search takes what is left. The
    // wrappers carry stable ids for the UI tests, which measure their resolved bounds.
    let mut filters =
        div().id("clips-filters").flex().flex_row().flex_wrap().items_center().gap_2().child(
            Input::new(state.clip_search.as_ref().unwrap())
                .with_size(Size::Medium)
                .flex_grow(1.0)
                .min_w_40()
                .max_w_56(),
        );
    if let Some(game_filter) = state.game_filter.clone() {
        filters = filters.child(
            div()
                .id("filter-game")
                .child(
                    Select::new(&game_filter).with_size(Size::Medium).placeholder(ALL_GAMES).w_48(),
                )
                .test_support(),
        );
    }
    if let Some(date_filter) = state.date_filter.clone() {
        filters = filters.child(
            div()
                .id("filter-date")
                .child(
                    Select::new(&date_filter).with_size(Size::Medium).placeholder(DATES[0]).w_40(),
                )
                .test_support(),
        );
    }
    if let Some(sort_filter) = state.sort_filter.clone() {
        filters = filters.child(
            div()
                .id("filter-sort")
                .child(Select::new(&sort_filter).with_size(Size::Medium).w_40())
                .test_support(),
        );
    }
    page = page.child(filters.test_support());

    if state.filters_active(cx) {
        page = page.child(
            Button::new("clear-filters").ghost().small().label("Clear filters").on_click(
                cx.listener(|app, _, window, cx| {
                    app.reset_filters(window, cx);
                }),
            ),
        );
    }

    if state.pending.contains("clips") && state.clips.is_empty() {
        // The first library answer is on its way; skeletons keep the page's shape
        // without promising "no clips" before the truth has arrived.
        page = page.child(skeleton_gallery());
    } else if visible.is_empty() {
        page = page.child(
            Empty::new().header(
                EmptyHeader::new().title(EmptyTitle::new().child(if state.clips.is_empty() { "No clips yet" } else { "No matching clips" })).description(
                    EmptyDescription::new().child(if state.clips.is_empty() {
                        "Start recording, then save a replay to see it here."
                    } else {
                        "Try a different search or clear the filters."
                    }),
                ),
            ),
        );
    } else {
        let count = Label::new(format!(
            "{} clip{} of {}",
            visible.len(),
            if visible.len() == 1 { "" } else { "s" },
            state.clips.len()
        ))
        .text_xs();
        let mut grid = div().id("clips-grid").flex().flex_row().flex_wrap().gap_4();
        for clip in &visible {
            grid = grid.child(tile(state, clip, cx).test_support());
        }
        page = page
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2().justify_between()
                    .child(count)
                    .child(count_tools(state, cx)),
            )
            .child(grid);
    }
    page
}

/// The selection toolbar: a montage is exportable once two clips are picked.
fn count_tools(app: &mut App, cx: &mut Context<App>) -> Div {
    let mut row = div().flex().flex_row().flex_wrap().items_center().gap_2();
    let picked = app.selected.len();
    if !app.selecting {
        row = row.child(Button::new("select-mode").ghost().small().label("Select").on_click(
            cx.listener(|app, _, _, cx| {
                if app.selecting {
                    app.selected.clear();
                }
                app.selecting = !app.selecting;
                cx.notify();
            }),
        ));
        return row;
    }
    if picked > 0 {
        row = row.child(Button::new("clear-selection").ghost().small().label("Clear").on_click(
            cx.listener(|app, _, _, cx| {
                app.selected.clear();
                cx.notify();
            }),
        ));
    }
    row = row.child(
        Button::new("export-montage")
            .small()
            .label(format!("Export montage ({picked})"))
            .disabled(app.job.running || picked < 2 || app.pending.contains("export"))
            .on_click(cx.listener(move |app, _, _, cx| {
                let ids = std::mem::take(&mut app.selected);
                if ids.len() < 2 {
                    return;
                }
                app.selecting = false;
                app.notify(
                    crate::ui::notifications::NoticeKind::Info,
                    "Stitching the montage…",
                    None,
                );
                app.request(Command::ExportMontage { clip_ids: ids.into_iter().collect() }, cx);
            })),
    );
    row = row.child(Button::new("select-mode").ghost().small().label("Done").on_click(
        cx.listener(|app, _, _, cx| {
            app.selecting = false;
            app.selected.clear();
            cx.notify();
        }),
    ));
    row
}

/// One thumbnail tile of the grid.
fn tile(app: &App, clip: &ClipSummary, cx: &mut Context<App>) -> Stateful<Div> {
    use gpui_kit::assets::IconName;
    let open_id = clip.clip_id.clone();
    let select_id = clip.clip_id.clone();
    let view_id = clip.clip_id.clone();
    let tile_id = clip.clip_id.clone();
    let hovering = app.hovered.as_deref() == Some(clip.clip_id.as_str());

    // The hover scrubber: while the mouse is over a tile the cover cycles between the
    // stills the controller cached for the clip.
    let mut frames: Vec<String> = Vec::new();
    if let Some(thumb) = app.thumbnails.get(&clip.clip_id) {
        frames.push(thumb.clone());
    }
    if let Some(shots) = app.shots.get(&clip.clip_id) {
        frames.extend(shots.iter().cloned());
    }
    let shown = if hovering && frames.len() > 1 {
        let index = (app.ticks as usize / 18) % frames.len();
        frames.into_iter().nth(index).unwrap_or_default()
    } else {
        frames.into_iter().next().unwrap_or_default()
    };
    let title = clip_title(clip);
    let error = app.thumbnail_errors.get(&clip.clip_id);
    let mut image = div().relative().size_full().overflow_hidden().rounded_lg().bg(cx.theme().muted);
    if !shown.is_empty() {
        // Strings are embedded asset names in GPUI, even when they start with '/'.
        image = image.child(img(std::path::PathBuf::from(shown))
            .size_full().rounded_lg().object_fit(ObjectFit::Cover)
            .with_loading(|| Skeleton::new().size_full().into_any_element())
            .with_fallback(|| div().size_full().flex().items_center().justify_center()
                .child("Preview unavailable").into_any_element()));
    } else {
        image = image.child(div().size_full().flex().items_center().justify_center().gap_2()
            .child(Label::new(if error.is_some() { "Preview unavailable" } else { "Loading preview…" })
                .text_sm().text_color(cx.theme().muted_foreground)));
    }
    image = image.child(div().id(SharedString::from(format!("duration-{}", clip.clip_id))).test_support()
        .absolute().bottom_2().right_2().rounded_md().px_2().py_1()
        .bg(cx.theme().background).text_color(cx.theme().foreground).text_xs()
        .child(super::viewer::timecode(clip.duration_seconds)));
    let picked = app.selected.contains(&clip.clip_id);
    let preview = Button::new(SharedString::from(format!("preview-{view_id}")))
        .ghost().w_full().h_auto().p_0().aspect_ratio(16.0 / 9.0)
        .accessibility_label(format!("View {title}"))
        .disabled(app.pending.contains("prepare"))
        .child(image)
        .on_click(cx.listener(move |app, _, window, cx| {
            if app.selecting {
                if !app.selected.remove(&view_id) { app.selected.insert(view_id.clone()); }
                cx.notify();
            } else {
                app.view_clip(view_id.clone(), window, cx);
            }
        }));
    let mut identity = div().flex().items_center().gap_2()
        .child(Label::new(title).text_sm().truncate().flex_1());
    if clip.favorite {
        identity = identity.child(gpui_kit::component::Icon::from(IconName::StarFill).small());
    }
    let body = div().flex().flex_col().gap_1().w_full().min_w_0()
        .child(identity)
        .child(Label::new(created_at(clip.created_at_unix)).text_xs().text_color(cx.theme().muted_foreground))
        .child(Label::new(format!("{} × {}   {} audio track{}", clip.width, clip.height,
            clip.audio_labels.len(), if clip.audio_labels.len() == 1 { "" } else { "s" }))
            .text_xs().text_color(cx.theme().muted_foreground));
    let mut commands = div().flex().items_center().gap_2();
    if app.selecting {
        commands = commands.child(
            Checkbox::new(SharedString::from(format!("select-{select_id}")))
                .label("Select clip")
                .checked(picked)
                .on_change(cx.listener(move |app, checked, _, cx| {
                    if *checked {
                        app.selected.insert(select_id.clone());
                    } else {
                        app.selected.remove(&select_id);
                    }
                    cx.notify();
                })),
        );
    }
    commands = commands
        .child(
            Button::new(SharedString::from(format!("open-{open_id}")))
                .label("View").icon(IconName::Play).small().secondary()
                .disabled(app.selecting || app.pending.contains("prepare"))
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.view_clip(open_id.clone(), window, cx);
                })),
        )
        .child(div().flex_1())
        .child(actions_menu(app, clip, cx));
    if error.is_some() {
        let retry_id = clip.clip_id.clone();
        commands = commands.child(Button::new(SharedString::from(format!("retry-{retry_id}")))
            .ghost().small().label("Retry preview")
            .on_click(cx.listener(move |app, _, _, cx| app.retry_thumbnail(&retry_id, cx))));
    }

    div()
        .id(SharedString::from(format!("tile-{tile_id}")))
        .flex().flex_col().gap_2().w_72().flex_shrink_0().min_w_0()
        .child(preview)
        .child(body)
        .on_hover(cx.listener(move |app, hovered, _, cx| {
            if *hovered {
                let changed = app.hovered.as_deref() != Some(tile_id.as_str());
                app.hovered = Some(tile_id.clone());
                if changed {
                    cx.notify();
                }
                // The stills are fetched once; the request queue never duplicates one.
                if !app.shots.contains_key(&tile_id) && !app.pending.contains("prepare") && !app.job.running {
                    app.request(Command::ClipShots { clip_id: tile_id.clone() }, cx);
                }
            } else if app.hovered.is_some() {
                let changed = app.hovered.as_deref() == Some(tile_id.as_str());
                app.hovered = None;
                if changed {
                    cx.notify();
                }
            }
        }))
        .child(commands)
}

pub(super) fn clip_title(clip: &ClipSummary) -> String {
    clip.game.clone().filter(|game| !game.trim().is_empty()).unwrap_or_else(|| {
        std::path::Path::new(&clip.path).file_stem()
            .map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_else(|| clip.clip_id.clone())
    })
}

fn created_at(seconds: u64) -> String {
    let seconds = seconds as libc::time_t;
    // SAFETY: localtime_r only writes into this caller-owned tm.
    let mut time: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&seconds, &mut time) }.is_null() { return "Date unavailable".into(); }
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        .get(time.tm_mon as usize).copied().unwrap_or("");
    format!("{} {month} {}, {:02}:{:02}", time.tm_mday, time.tm_year + 1900, time.tm_hour, time.tm_min)
}

fn actions_menu(app: &App, clip: &ClipSummary, cx: &mut Context<App>) -> impl IntoElement {
    use gpui_kit::assets::IconName;
    let weak = cx.entity().downgrade();
    let id = clip.clip_id.clone();
    let favorite = clip.favorite;
    Button::new(SharedString::from(format!("actions-{id}")))
        .ghost().small().icon(IconName::Ellipsis).accessibility_label("Clip actions")
        .disabled(app.pending.contains("prepare"))
        .dropdown_menu(move |menu, _, _| {
            let edit = id.clone();
            let star = id.clone();
            let delete = id.clone();
            let reload = id.clone();
            let edit_app = weak.clone();
            let star_app = weak.clone();
            let delete_app = weak.clone();
            let reload_app = weak.clone();
            menu.item(PopupMenuItem::new("Edit").on_click(move |_, _, cx| {
                let _ = edit_app.update(cx, |app, cx| app.open_clip(edit.clone(), View::Editor, cx));
            }))
                .item(PopupMenuItem::new(if favorite { "Unstar" } else { "Star" }).icon(IconName::Star)
                    .on_click(move |_, _, cx| {
                        let _ = star_app.update(cx, |app, cx| app.toggle_favorite(star.clone(), cx));
                    }))
                .item(PopupMenuItem::new("Reload preview").on_click(move |_, _, cx| {
                    let _ = reload_app.update(cx, |app, cx| app.retry_thumbnail(&reload, cx));
                }))
                .separator()
                .item(PopupMenuItem::new("Delete…").icon(IconName::Trash).on_click(move |_, window, cx| {
                    let _ = delete_app.update(cx, |app, cx| confirm_delete(app, delete.clone(), window, cx));
                }))
        })
}

/// Asks the user before a recording is removed.
pub(super) fn confirm_delete(
    app: &mut App,
    clip_id: String,
    window: &mut Window,
    cx: &mut Context<App>,
) {
    let Some(clip) = app.clips.iter().find(|clip| clip.clip_id == clip_id) else {
        return;
    };
    let title = match &clip.game {
        Some(game) => game.clone(),
        None => "This recording".to_string(),
    };
    window.open_alert_dialog(cx, move |alert, _, _| {
        // The builder can be asked again, so the confirm button gets its own copy.
        let clip_id = clip_id.clone();
        alert
            .title(format!("Delete “{title}”?"))
            .description("The recording and its sidecar are removed for good.")
            .confirm()
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx_| {
                let reached = cx_
                    .global::<AppRef>()
                    .0
                    .upgrade()
                    .map(|app| {
                        app.update(cx_, |app, cx_| {
                            app.request(Command::DeleteClip { clip_id: clip_id.clone() }, cx_);
                        })
                    })
                    .is_some();
                reached
            })
            .on_cancel(|_, _, _| true)
    });
}
