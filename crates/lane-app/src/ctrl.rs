//! The controller: reads the store, fills the interface's models and carries out what the
//! interface asks for. Everything runs on the interface's thread.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Display;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use lane_core::dates::{self, Due};
use lane_core::link::{How, Join, Status as SyncStatus, Target as Computer};
use lane_core::{
    Approval, Ask, Backup, COLOURS, Id, InboxItem, Item, ItemPatch, Kind, Label, Module, NewItem, Priority, Project, Restored, Status, StatusKind, Store,
    SyncState,
};
use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::colour::{accent_for, color, hex_color, on_accent, rgb};
use crate::tile::{Tile, Tiles};
use crate::{
    ActivityRow, App, BackupRow, CalDay, CardData, Chip, ColumnData, CommentRow, DetailData, Drag, Icons, InboxRow, Keyboard, ListEntry, MainWindow, MdBlock,
    MenuEntry, Menus, ModuleProgress, PaletteRow, Platform, ProjectEntry, Segment, Shell, SideEntry, StatTile, Theme, md,
};

/// The name changes made in the app are recorded under. Agents appear under their own.
const ME: &str = "You";

thread_local! {
    static CTRL: RefCell<Option<Rc<Ctrl>>> = const { RefCell::new(None) };
}

// The pages, as the interface numbers them.
const BOARD: i32 = 1;
const LIST: i32 = 2;
const SETTINGS: i32 = 3;
const INBOX: i32 = 4;

/// What a chooser changes: an item that exists, or the one being written in the new-item form.
#[derive(Clone, Copy, PartialEq)]
enum Target {
    Item(Id),
    Draft,
}

/// What the open menu is about.
#[derive(Clone, Copy, PartialEq)]
enum Menu {
    None,
    Project,
    Label(Id),
    Module(Id),
    Column(Id),
    View,
    Card(Id),
    More(Id),
    Field(Target, &'static str),
}

/// What the open dialog will do when it is confirmed.
#[derive(Clone, Copy, PartialEq)]
enum Prompt {
    None,
    NewProject,
    EditProject(Id),
    DescribeProject(Id),
    DeleteProject(Id),
    NewLabel(Option<Target>),
    EditLabel(Id),
    DeleteLabel(Id),
    NewModule(Option<Target>),
    RenameModule(Id),
    DeleteModule(Id),
    NewColumn,
    RenameColumn(Id),
    DeleteColumn(Id),
    DeleteItem(Id),
    /// With what the user was told the item is waiting for.
    SendBack(Id, Ask),
    /// Puts back the copy in `State::restoring`.
    Restore,
    /// Turns sync on, with the computer named in the dialog.
    Connect(Join),
    /// Goes on with this board on both computers, or with the other one's.
    Settle(Restored),
    SyncOff,
}

/// A row of the palette, and what running it does.
#[derive(Clone, Copy)]
enum Action {
    Item(Id),
    Project(Id),
    Page(i32),
    NewItem,
    NewProject,
    Sidebar,
    Archive,
    Theme(i32),
}

/// The choices of an item that choosers change.
#[derive(Clone)]
struct Fields {
    status_id: Id,
    priority: Priority,
    kind: Kind,
    module_id: Option<Id>,
    labels: Vec<Id>,
    due: Option<String>,
}

impl Fields {
    fn of(item: &Item) -> Self {
        Fields {
            status_id: item.status_id,
            priority: item.priority,
            kind: item.kind,
            module_id: item.module_id,
            labels: item.labels.clone(),
            due: item.due.clone(),
        }
    }
}

struct State {
    project: Option<Project>,
    projects: Vec<Project>,
    statuses: Vec<Status>,
    modules: Vec<Module>,
    labels: Vec<Label>,
    /// The project's items that aren't archived.
    items: Vec<Item>,
    /// What is waiting on the user, in every project.
    inbox: Vec<InboxItem>,
    /// The approval that the notice on screen offers to undo.
    approval: Option<Approval>,
    /// The copies of the board listed in Settings.
    backups: Vec<Backup>,
    /// The copy the question on screen is about. The list can change under it.
    restoring: Option<Backup>,
    /// Which computer the board is synced with, and whether the user was told it needs them.
    synced_as: Option<Option<String>>,
    sync_told: bool,
    /// The day today's copy was last seen to.
    backed_up: String,
    /// Its archived ones, loaded while the archive is showing.
    archived: Vec<Item>,
    f_labels: BTreeSet<Id>,
    f_module: Option<Id>,
    f_priorities: BTreeSet<i64>,
    f_kinds: BTreeSet<i64>,
    archive: bool,
    /// The item in the panel, with its text as last read, to tell what the user has changed.
    detail: Option<Id>,
    loaded_title: String,
    loaded_description: String,
    /// The item and description the panel's blocks were last made from.
    blocks_from: Option<(Id, String)>,
    menu: Menu,
    menu_at: (f32, f32),
    prompt: Prompt,
    draft: Fields,
    cal_target: Target,
    cal_month: (i32, u32),
    palette: Vec<Action>,
    /// The database's change counter when it was last read.
    seen: i64,
    /// 0 follow the system, 1 dark, 2 light.
    theme_mode: i32,
    /// The theme and colour last applied, to do it again only when they change.
    themed: Option<(bool, String)>,
}

impl State {
    /// The items the board and list show before filtering.
    fn view(&self) -> &[Item] {
        if self.archive { &self.archived } else { &self.items }
    }

    fn filtered(&self) -> bool {
        !self.f_labels.is_empty() || self.f_module.is_some() || !self.f_priorities.is_empty() || !self.f_kinds.is_empty()
    }

    fn passes(&self, item: &Item) -> bool {
        (self.f_labels.is_empty() || item.labels.iter().any(|l| self.f_labels.contains(l)))
            && self.f_module.is_none_or(|m| item.module_id == Some(m))
            && (self.f_priorities.is_empty() || self.f_priorities.contains(&item.priority.as_i64()))
            && (self.f_kinds.is_empty() || self.f_kinds.contains(&item.kind.as_i64()))
    }

    fn status(&self, id: Id) -> Option<&Status> {
        self.statuses.iter().find(|s| s.id == id)
    }

    fn closed(&self, item: &Item) -> bool {
        self.status(item.status_id).is_some_and(|s| s.kind.is_closed())
    }

    fn module_name(&self, id: Option<Id>) -> String {
        id.and_then(|id| self.modules.iter().find(|m| m.id == id)).map(|m| m.name.clone()).unwrap_or_default()
    }

    fn chips(&self, labels: &[Id]) -> Vec<Chip> {
        self.labels.iter().filter(|l| labels.contains(&l.id)).map(|l| Chip { text: l.name.as_str().into(), colour: hex_color(&l.colour) }).collect()
    }
}

struct Ctrl {
    ui: slint::Weak<MainWindow>,
    store: Store,
    shell: Rc<dyn Shell>,
    data_dir: PathBuf,
    exe: PathBuf,
    /// Kept between reloads so each column stays in place, with its scroll position.
    columns: Rc<VecModel<ColumnData>>,
    /// What each column last showed and the rows it shows it with, to redraw only what changed.
    board: RefCell<Vec<(Column, Rc<VecModel<CardData>>)>>,
    /// The same for the list page.
    lines: RefCell<Vec<Line>>,
    list: Rc<VecModel<ListEntry>>,
    tiles: RefCell<Tiles>,
    /// The screen scale the sidebar's tiles were last drawn for.
    tile_scale: Cell<f32>,
    /// The window exists and [`Ctrl::window_ready`] has done its work.
    window_ready: Cell<bool>,
    s: RefCell<State>,
    poll: Timer,
    notice_timer: Timer,
}

/// Gives the page the keyboard when what had it is gone, such as a label an agent deleted.
fn keep_keyboard(ui: &MainWindow) {
    let keyboard = ui.global::<Keyboard>();
    if !keyboard.get_covered() && crate::repaint::keyboard_lost(ui.window()) {
        keyboard.set_to_page(keyboard.get_to_page() + 1);
    }
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

/// Gives the interface new rows, touching only those that differ from the ones it has. A row that is
/// drawn again from nothing loses the pointer and the keyboard. `same` is as in [`steps`]. For rows
/// that hold no list of their own: two such lists never compare as equal.
fn publish<T: Clone + PartialEq + 'static>(shown: ModelRc<T>, rows: Vec<T>, same: impl Fn(&T, &T) -> bool, set: impl FnOnce(ModelRc<T>)) {
    let was: Vec<T> = shown.iter().collect();
    match shown.as_any().downcast_ref::<VecModel<T>>() {
        Some(shown) => revise(shown, &was, &rows, same, T::clone),
        None if was != rows => set(model(rows)),
        None => {}
    }
}

/// One step along a list on its way to becoming another. The numbers are places in the new rows.
#[derive(Debug, PartialEq)]
enum Step {
    Keep,
    Change(usize),
    Add(usize),
    Remove,
}

/// Past this many rows added and removed, a list is given over again whole.
const MOST_MOVED: usize = 32;

/// How to get from `was` to `now`, or `None` when so much moved that starting over is less work.
/// `same` says whether two rows stand for one thing. A row is only ever changed into the same thing
/// as before: a button being pressed on it, or one the keyboard is on, then still means what it did.
fn steps<K: PartialEq>(was: &[K], now: &[K], same: impl Fn(&K, &K) -> bool) -> Option<Vec<Step>> {
    let mut steps = Vec::with_capacity(now.len());
    let (mut at, mut moved) = (0, 0);
    for (i, new) in now.iter().enumerate() {
        while let Some(old) = was.get(at).filter(|old| !same(old, new)) {
            // It is wanted further down, unless it is the one that moved: then the next row fits here.
            let skipped = was.get(at + 1).is_some_and(|next| same(next, new));
            if !skipped && now[i..].iter().any(|n| same(old, n)) {
                break;
            }
            steps.push(Step::Remove);
            at += 1;
            moved += 1;
            if moved > MOST_MOVED {
                return None;
            }
        }
        match was.get(at) {
            Some(old) if same(old, new) => {
                steps.push(if old == new { Step::Keep } else { Step::Change(i) });
                at += 1;
            }
            _ => {
                steps.push(Step::Add(i));
                moved += 1;
            }
        }
        if moved > MOST_MOVED {
            return None;
        }
    }
    let left = was.len() - at;
    steps.extend((0..left).map(|_| Step::Remove));
    (moved + left <= MOST_MOVED).then_some(steps)
}

/// Changes a list's rows into others, touching as few as it can: the rows that stay the same are
/// left alone, and so keep what is drawn from them and the scroll position.
/// `was` is what `shown` was last given.
fn revise<K: PartialEq, T: Clone + 'static>(shown: &VecModel<T>, was: &[K], now: &[K], same: impl Fn(&K, &K) -> bool, row: impl Fn(&K) -> T) {
    let start = was.iter().zip(now).take_while(|(a, b)| a == b).count();
    let end = was[start..].iter().rev().zip(now[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    let new = &now[start..now.len() - end];
    let steps = if shown.row_count() == was.len() { steps(&was[start..was.len() - end], new, same) } else { None };
    let Some(steps) = steps else {
        shown.set_vec(now.iter().map(row).collect::<Vec<_>>());
        return;
    };
    let mut at = start;
    for step in steps {
        match step {
            Step::Keep => at += 1,
            Step::Change(i) => {
                shown.set_row_data(at, row(&new[i]));
                at += 1;
            }
            Step::Add(i) => {
                shown.insert(at, row(&new[i]));
                at += 1;
            }
            Step::Remove => {
                shown.remove(at);
            }
        }
    }
}

/// A card, and the labels it shows. Kept apart so two of them can be compared.
type Card = (CardData, Vec<Chip>);

fn card_data((card, chips): &Card) -> CardData {
    CardData { labels: model(chips.clone()), ..card.clone() }
}

/// A column as the board shows it.
#[derive(Clone, PartialEq)]
struct Column {
    id: i32,
    name: SharedString,
    kind: i32,
    /// The last one stands for the end of the column.
    cards: Vec<Card>,
}

impl Column {
    fn count(&self) -> usize {
        self.cards.len() - 1
    }

    fn data(&self, cards: &Rc<VecModel<CardData>>) -> ColumnData {
        ColumnData { id: self.id, name: self.name.clone(), kind: self.kind, count: self.count() as i32, cards: cards.clone().into() }
    }
}

/// A line of the list page, as it can be compared.
#[derive(PartialEq)]
struct Line {
    heading: bool,
    first: bool,
    column: i32,
    name: SharedString,
    kind: i32,
    count: i32,
    card: Card,
}

impl Line {
    fn data(&self) -> ListEntry {
        ListEntry {
            heading: self.heading,
            first: self.first,
            column: self.column,
            name: self.name.clone(),
            kind: self.kind,
            count: self.count,
            card: card_data(&self.card),
        }
    }
}

/// The first letter of a person's or agent's name, for the circle beside what they did.
fn initial(name: &str) -> SharedString {
    name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect::<String>()).unwrap_or_else(|| "?".into()).into()
}

fn due_parts(due: &Option<String>, today: &str) -> (SharedString, i32) {
    match due {
        Some(d) => {
            let (text, how) = dates::due_label(d, today);
            (
                text.into(),
                match how {
                    Due::Later => 1,
                    Due::Soon => 2,
                    Due::Overdue => 3,
                },
            )
        }
        None => (SharedString::new(), 0),
    }
}

/// "Tomorrow" as "Due tomorrow", "Dec 15" as "Due Dec 15".
fn due_in_words(due: &str) -> SharedString {
    match due {
        "" => "".into(),
        "Today" | "Tomorrow" | "Yesterday" => format!("Due {}", due.to_lowercase()).into(),
        date => format!("Due {date}").into(),
    }
}

/// How many of a card's labels fit on its row of chips, beside its module, due date and comment
/// count. The rest are shown as a count. Widths are estimated from the number of letters.
fn labels_that_fit(labels: &[Chip], module: &str, due: &str, comments: i64) -> usize {
    const ROW: f32 = 262.0;
    const LETTER: f32 = 6.4;
    let chip = |text: &str| 36.0 + text.chars().count() as f32 * LETTER;
    let mut used = 0.0;
    if !module.is_empty() {
        used += chip(module);
    }
    if !due.is_empty() {
        used += chip(due);
    }
    if comments > 0 {
        used += 32.0;
    }
    let mut fit = 0;
    for (i, label) in labels.iter().enumerate() {
        let width = 31.0 + label.text.chars().count() as f32 * LETTER;
        let count = if i + 1 < labels.len() { 26.0 } else { 0.0 };
        if used + width + count > ROW {
            break;
        }
        used += width;
        fit += 1;
    }
    fit
}

/// What happened to an item with its key in place of "it": "moved it to Done" as "moved GO-3 to Done".
fn name_item(text: &str, key: &str) -> Option<String> {
    let mut words: Vec<&str> = text.split(' ').collect();
    let at = words.iter().position(|w| *w == "it")?;
    words[at] = key;
    Some(words.join(" "))
}

fn entry(id: &str, value: Id, title: &str) -> MenuEntry {
    MenuEntry { id: id.into(), value: value as i32, title: title.into(), ..Default::default() }
}

fn line() -> MenuEntry {
    MenuEntry { line: true, ..Default::default() }
}

fn head(title: &str) -> MenuEntry {
    MenuEntry { head: true, title: title.into(), ..Default::default() }
}

/// 2 ticked, 1 not: for items that show a tick.
fn tick(on: bool) -> i32 {
    if on { 2 } else { 1 }
}

macro_rules! bind {
    ($ctrl:expr, $target:ident . $on:ident, |$c:ident $(, $arg:ident)*| $body:block) => {{
        let weak = Rc::downgrade($ctrl);
        $target.$on(move |$($arg),*| {
            if let Some($c) = weak.upgrade() $body
        });
    }};
}

pub fn run(platform: Platform) -> Result<(), Box<dyn std::error::Error>> {
    let store = Store::open(&platform.data_dir.join("lane.db"))?;
    let ui = MainWindow::new()?;
    let columns = Rc::new(VecModel::<ColumnData>::default());
    ui.global::<App>().set_columns(ModelRc::from(columns.clone()));
    let list = Rc::new(VecModel::<ListEntry>::default());
    ui.global::<App>().set_list_rows(ModelRc::from(list.clone()));
    let state = State {
        project: None,
        projects: Vec::new(),
        statuses: Vec::new(),
        modules: Vec::new(),
        labels: Vec::new(),
        items: Vec::new(),
        inbox: Vec::new(),
        approval: None,
        backups: Vec::new(),
        restoring: None,
        synced_as: None,
        sync_told: false,
        backed_up: String::new(),
        archived: Vec::new(),
        f_labels: BTreeSet::new(),
        f_module: None,
        f_priorities: BTreeSet::new(),
        f_kinds: BTreeSet::new(),
        archive: false,
        detail: None,
        loaded_title: String::new(),
        loaded_description: String::new(),
        blocks_from: None,
        menu: Menu::None,
        menu_at: (0.0, 0.0),
        prompt: Prompt::None,
        draft: Fields { status_id: 0, priority: Priority::None, kind: Kind::Task, module_id: None, labels: Vec::new(), due: None },
        cal_target: Target::Draft,
        cal_month: dates::year_month(&dates::today()),
        palette: Vec::new(),
        // No version of the file, so the first load counts as a change.
        seen: -1,
        theme_mode: 0,
        themed: None,
    };
    let ctrl = Rc::new(Ctrl {
        ui: ui.as_weak(),
        store,
        shell: platform.shell,
        data_dir: platform.data_dir,
        exe: platform.exe,
        columns,
        board: RefCell::new(Vec::new()),
        lines: RefCell::new(Vec::new()),
        list,
        tiles: RefCell::new(Tiles::default()),
        tile_scale: Cell::new(0.0),
        window_ready: Cell::new(false),
        s: RefCell::new(state),
        poll: Timer::default(),
        notice_timer: Timer::default(),
    });
    ctrl.wire(&ui);
    ctrl.start(&ui);
    CTRL.with(|c| *c.borrow_mut() = Some(ctrl.clone()));
    ui.show()?;
    // The window exists only after the first turn of the event loop, and this can come before that:
    // `tick` tries again.
    let weak = Rc::downgrade(&ctrl);
    Timer::single_shot(Duration::from_millis(1), move || {
        if let Some(c) = weak.upgrade() {
            c.window_ready();
        }
    });
    #[cfg(debug_assertions)]
    crate::dev::play(&ui);
    slint::run_event_loop()?;
    ctrl.flush_detail();
    CTRL.with(|c| c.borrow_mut().take());
    ui.hide()?;
    Ok(())
}

pub fn external_command(command: &str) {
    let Some(ctrl) = CTRL.with(|c| c.borrow().clone()) else { return };
    match command {
        "show" => {
            if let Some(ui) = ctrl.ui.upgrade() {
                let _ = ui.show();
                ctrl.shell.raise(ui.window());
            }
        }
        "quit" => {
            ctrl.flush_detail();
            ctrl.save_window();
            let _ = slint::quit_event_loop();
        }
        _ => {}
    }
}

impl Ctrl {
    fn ui(&self) -> MainWindow {
        self.ui.upgrade().expect("the window outlives its controller")
    }

    // ─── Start-up and wiring ───────────────────────────────────────────────

    fn start(self: &Rc<Self>, ui: &MainWindow) {
        let app = ui.global::<App>();
        let weak = ui.as_weak();
        self.shell.code_font(Box::new(move |name| {
            let _ = weak.upgrade_in_event_loop(move |ui| ui.global::<Theme>().set_mono(name.into()));
        }));
        app.set_version(env!("CARGO_PKG_VERSION").into());
        app.set_report_note(lane_core::report::hint(env!("CARGO_PKG_VERSION"), &self.shell.system_name()).into());
        app.set_colour_choices(model(COLOURS.iter().map(|(_, hex)| hex_color(hex)).collect()));
        app.set_data_path(self.data_dir.join("lane.db").to_string_lossy().as_ref().into());
        let exe = self.exe.to_string_lossy().into_owned();
        app.set_mcp_command(format!("claude mcp add --scope user lane -- \"{exe}\" mcp").into());
        app.set_mcp_json(
            format!(
                "{{\n  \"mcpServers\": {{\n    \"lane\": {{\n      \"command\": \"{}\",\n      \"args\": [\"mcp\"]\n    }}\n  }}\n}}",
                exe.replace('\\', "\\\\")
            )
            .into(),
        );

        if let Err(e) = self.store.seed_first_run() {
            self.fail(e);
        }
        let setting = |key: &str| self.store.setting(key);
        let mode = match setting("theme").as_deref() {
            Some("dark") => 1,
            Some("light") => 2,
            _ => 0,
        };
        app.set_theme_mode(mode);
        app.set_sidebar_hidden(setting("sidebar").as_deref() == Some("hidden"));
        app.set_page(setting("page").and_then(|p| p.parse::<i32>().ok()).filter(|p| (0..=LIST).contains(p) || *p == INBOX).unwrap_or(BOARD));
        if let (Some(w), Some(h)) = (setting("width").and_then(|v| v.parse::<f32>().ok()), setting("height").and_then(|v| v.parse::<f32>().ok()))
            && w >= 780.0
            && h >= 480.0
        {
            ui.window().set_size(slint::LogicalSize::new(w, h));
        }
        if setting("maximized").as_deref() == Some("1") {
            ui.window().set_maximized(true);
        }
        {
            let mut s = self.s.borrow_mut();
            s.theme_mode = mode;
            let wanted = setting("current_project").and_then(|v| v.parse::<Id>().ok());
            s.project = wanted.and_then(|id| self.store.project(id).ok());
        }
        self.reload();

        // Agents change the same file through the MCP server: look for that about once a second.
        let weak = Rc::downgrade(self);
        self.poll.start(TimerMode::Repeated, Duration::from_millis(1000), move || {
            if let Some(c) = weak.upgrade() {
                c.tick();
            }
        });
    }

    fn wire(self: &Rc<Self>, ui: &MainWindow) {
        let app = ui.global::<App>();
        bind!(self, app.on_navigate, |c, page| {
            c.navigate(page);
        });
        bind!(self, app.on_toggle_sidebar, |c| {
            c.toggle_sidebar();
        });
        bind!(self, app.on_switch_project, |c, id| {
            c.switch_project(id as Id);
        });
        bind!(self, app.on_project_menu, |c, x, y| {
            c.project_menu(x, y);
        });
        bind!(self, app.on_new_project, |c| {
            c.ask_new_project();
        });

        bind!(self, app.on_toggle_label, |c, id| {
            c.toggle_label(id as Id);
        });
        bind!(self, app.on_toggle_module, |c, id| {
            c.toggle_module(id as Id);
        });
        bind!(self, app.on_label_menu, |c, id, x, y| {
            c.label_menu(id as Id, x, y);
        });
        bind!(self, app.on_module_menu, |c, id, x, y| {
            c.module_menu(id as Id, x, y);
        });
        bind!(self, app.on_add_label, |c| {
            c.ask_new_label(None);
        });
        bind!(self, app.on_add_module, |c| {
            c.ask_new_module(None);
        });

        bind!(self, app.on_approve, |c, id| {
            c.approve(id as Id);
        });
        bind!(self, app.on_send_back, |c, id| {
            c.ask_send_back(id as Id);
        });
        bind!(self, app.on_put_back, |c, id| {
            c.put_back(id as Id);
        });
        bind!(self, app.on_restore_backup, |c, at| {
            c.ask_restore(at.max(0) as usize);
        });
        bind!(self, app.on_sync_act, |c, what| {
            c.ask_sync(what.as_str());
        });
        bind!(self, app.on_notice_acted, |c| {
            c.undo_approval();
        });

        bind!(self, app.on_cursor_move, |c, way| {
            c.move_cursor(&way);
        });
        bind!(self, app.on_cursor_settle, |c| {
            c.settle_cursor(&c.ui().global::<App>());
        });
        bind!(self, app.on_cursor_open, |c| {
            c.open_at_cursor();
        });
        bind!(self, app.on_cursor_carry, |c, way| {
            c.carry(&way);
        });
        bind!(self, app.on_clear_filters, |c| {
            c.clear_filters();
        });
        bind!(self, app.on_open_item, |c, id| {
            c.open_item(id as Id);
        });
        bind!(self, app.on_card_menu, |c, id, x, y| {
            c.card_menu(id as Id, x, y);
        });
        bind!(self, app.on_drop_item, |c, id, column, before| {
            c.drop_item(id as Id, column as Id, before as Id);
        });
        bind!(self, app.on_new_item, |c, column| {
            c.new_item(column as Id);
        });
        bind!(self, app.on_column_menu, |c, id, x, y| {
            c.column_menu(id as Id, x, y);
        });
        bind!(self, app.on_add_column, |c| {
            c.ask_new_column();
        });
        bind!(self, app.on_view_menu, |c, x, y| {
            c.view_menu(x, y);
        });

        bind!(self, app.on_close_detail, |c| {
            c.close_detail();
        });
        bind!(self, app.on_detail_commit, |c| {
            c.flush_detail();
        });
        bind!(self, app.on_detail_field, |c, field, x, y| {
            let id = c.s.borrow().detail;
            if let Some(id) = id {
                c.field_menu(Target::Item(id), field.as_str(), x, y);
            }
        });
        bind!(self, app.on_detail_menu, |c, x, y| {
            c.more_menu(x, y);
        });
        bind!(self, app.on_send_comment, |c| {
            c.send_comment();
        });
        bind!(self, app.on_toggle_check, |c, line| {
            c.toggle_check(line);
        });

        bind!(self, app.on_composer_field, |c, field, x, y| {
            c.field_menu(Target::Draft, field.as_str(), x, y);
        });
        bind!(self, app.on_composer_submit, |c| {
            c.composer_submit();
        });
        bind!(self, app.on_composer_cancel, |c| {
            c.ui().global::<App>().set_composer_open(false);
        });

        bind!(self, app.on_prompt_submit, |c| {
            c.prompt_submit();
        });
        bind!(self, app.on_prompt_cancel, |c| {
            c.close_prompt();
        });

        bind!(self, app.on_cal_shift, |c, step| {
            c.cal_shift(step);
        });
        bind!(self, app.on_cal_move, |c, days, months| {
            c.cal_move(days, months);
        });
        bind!(self, app.on_cal_pick, |c, what| {
            c.cal_pick(what.as_str());
        });
        bind!(self, app.on_cal_close, |c| {
            c.ui().global::<App>().set_cal_open(false);
        });

        bind!(self, app.on_open_palette, |c| {
            c.open_palette();
        });
        bind!(self, app.on_palette_edited, |c, text| {
            c.fill_palette(text.as_str());
        });
        bind!(self, app.on_palette_run, |c, index| {
            c.palette_run(index);
        });
        bind!(self, app.on_palette_close, |c| {
            c.ui().global::<App>().set_palette_open(false);
        });

        bind!(self, app.on_set_theme, |c, mode| {
            c.set_theme(mode);
        });
        bind!(self, app.on_copy, |c, what| {
            c.copy(what.as_str());
        });
        bind!(self, app.on_open_data_folder, |c| {
            c.shell.open_folder(&c.data_dir);
        });
        bind!(self, app.on_report_problem, |c| {
            c.shell.open_url(&lane_core::report::form_url(env!("CARGO_PKG_VERSION"), &c.shell.system_name()));
        });
        bind!(self, app.on_notice_dismissed, |c| {
            c.ui().global::<App>().set_notice_visible(false);
        });
        bind!(self, app.on_menu_chosen, |c, id, value| {
            c.menu_chosen(id.as_str(), value as Id);
        });
        app.on_menu_closed(|| {});

        let weak = Rc::downgrade(self);
        ui.window().on_close_requested(move || {
            if let Some(c) = weak.upgrade() {
                c.flush_detail();
                c.save_window();
            }
            CloseRequestResponse::HideWindow
        });
    }

    fn save(&self, key: &str, value: &str) {
        let _ = self.store.set_setting(key, value);
    }

    fn save_window(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let window = ui.window();
        let maximized = window.is_maximized();
        self.save("maximized", if maximized { "1" } else { "0" });
        if !maximized && !window.is_minimized() {
            let size = window.size().to_logical(window.scale_factor());
            self.save("width", &format!("{:.0}", size.width));
            self.save("height", &format!("{:.0}", size.height));
        }
    }

    // ─── Notices ───────────────────────────────────────────────────────────

    /// Says what happened, at the foot of the window for a few seconds. `kind`: 0 done, 1 worth
    /// knowing, 2 failed. `action` is a button on it.
    fn say(&self, text: &str, kind: i32, action: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let app = ui.global::<App>();
        app.set_notice(text.into());
        app.set_notice_kind(kind);
        app.set_notice_action(action.into());
        app.set_notice_visible(true);
        let time = if !action.is_empty() {
            8000
        } else if kind == 2 {
            6000
        } else {
            3200
        };
        let weak = self.ui.clone();
        self.notice_timer.start(TimerMode::SingleShot, Duration::from_millis(time), move || {
            if let Some(ui) = weak.upgrade() {
                ui.global::<App>().set_notice_visible(false);
            }
        });
    }

    fn notice(&self, text: &str, kind: i32) {
        self.say(text, kind, "");
    }

    fn fail(&self, error: impl Display) {
        let mut text = error.to_string();
        if let Some(first) = text.get(..1) {
            text = first.to_uppercase() + &text[1..];
        }
        self.say(&text, 2, "");
    }

    /// Carries out a change and shows the result; says why when it couldn't be made.
    fn change<T>(&self, result: lane_core::Result<T>) -> Option<T> {
        match result {
            Ok(v) => {
                self.reload();
                Some(v)
            }
            Err(e) => {
                self.fail(e);
                None
            }
        }
    }

    /// Does what needs the window to exist, the first time it does: styles its frame, and draws all
    /// of it again whenever the system throws its contents away.
    fn window_ready(&self) {
        if self.window_ready.get() {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let weak = self.ui.clone();
        let lost = move || {
            if let Some(ui) = weak.upgrade() {
                crate::repaint::whole_next_frame(ui.window());
            }
        };
        if self.shell.on_contents_lost(ui.window(), Box::new(lost)) {
            self.window_ready.set(true);
            self.s.borrow_mut().themed = None;
            self.apply_theme();
        }
    }

    // ─── Theme ─────────────────────────────────────────────────────────────

    fn apply_theme(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (mode, colour, themed) = {
            let s = self.s.borrow();
            (s.theme_mode, s.project.as_ref().map_or_else(|| COLOURS[0].1.to_string(), |p| p.colour.clone()), s.themed.clone())
        };
        let dark = self.dark(mode);
        let theme = ui.global::<Theme>();
        // Asked every time: the setting can change in the system while the theme stays as it is.
        let motion = self.shell.animations();
        if theme.get_motion() != motion {
            theme.set_motion(motion);
        }
        if themed.as_ref() == Some(&(dark, colour.clone())) {
            return;
        }
        theme.set_dark(dark);
        let accent = accent_for(rgb(&colour), dark);
        theme.set_accent(color(accent));
        theme.set_on_accent(color(on_accent(accent)));
        self.shell.style_window(ui.window(), dark, if dark { (0x10, 0x10, 0x10) } else { (0xf3, 0xf3, 0xf3) });
        // The tiles' colours follow the theme too.
        self.push_projects(&ui, &self.s.borrow());
        self.s.borrow_mut().themed = Some((dark, colour));
    }

    /// `mode`: 0 follow the system, 1 dark, 2 light.
    fn dark(&self, mode: i32) -> bool {
        match mode {
            1 => true,
            2 => false,
            _ => self.shell.system_dark(),
        }
    }

    fn set_theme(&self, mode: i32) {
        self.s.borrow_mut().theme_mode = mode;
        self.ui().global::<App>().set_theme_mode(mode);
        self.save("theme", ["system", "dark", "light"][mode.clamp(0, 2) as usize]);
        self.apply_theme();
    }

    /// Once a second: pick up what agents changed, and a change of the system's theme.
    fn tick(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.global::<Drag>().get_active() {
            return;
        }
        if self.store.data_version() != self.s.borrow().seen {
            self.reload();
        }
        self.window_ready();
        self.apply_theme();
        self.back_up();
        keep_keyboard(&ui);
        self.show_sync();
        // On a screen with another scale the pictures are drawn again at its size.
        if self.tile_scale.get() != ui.window().scale_factor() {
            self.load_icons(&ui);
            self.push_projects(&ui, &self.s.borrow());
        }
    }

    /// Makes the day's copy of the board, if no program has yet.
    fn back_up(&self) {
        let today = dates::today();
        if self.s.borrow().backed_up == today {
            return;
        }
        match self.store.back_up_daily() {
            Ok(true) => {}
            // Nothing to copy yet: look again later.
            Ok(false) => return,
            Err(e) => self.fail(format!("today's backup couldn't be made: {e}")),
        }
        self.s.borrow_mut().backed_up = today;
        self.show_backups();
    }

    // ─── Loading ───────────────────────────────────────────────────────────

    /// Reads the open project again and redraws everything from it.
    fn reload(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        // The cards are replaced, so a card being carried is let go.
        ui.global::<Drag>().set_active(false);
        let seen = self.store.data_version();
        // A board that was replaced has other items under the same numbers: what was open is not
        // what it was.
        let synced_as = self.store.sync_state().ok().flatten().map(|s| s.id().to_string());
        let replaced = {
            let mut s = self.s.borrow_mut();
            let replaced = s.synced_as.as_ref().is_some_and(|was| *was != synced_as) && synced_as.is_some();
            s.synced_as = Some(synced_as);
            if replaced {
                s.detail = None;
                s.approval = None;
                // A half-written item keeps its text. What was picked for it was the old board's.
                s.draft.status_id = 0;
                s.draft.module_id = None;
                s.draft.labels.clear();
            }
            replaced
        };
        if replaced {
            // A question about one thing must not be answered about another.
            self.close_menu();
            self.close_prompt();
            ui.global::<App>().set_cal_open(false);
        }
        let projects = self.store.projects().unwrap_or_default();
        let inbox = self.store.inbox().unwrap_or_default();
        // Another program may have changed a project's picture. What this one does to a picture goes
        // through `change_icon`.
        if seen != self.s.borrow().seen {
            self.load_icons(&ui);
        }
        {
            let mut s = self.s.borrow_mut();
            s.seen = seen;
            let before = s.project.as_ref().map(|p| p.id);
            let current = before.and_then(|id| projects.iter().find(|p| p.id == id)).or(projects.first()).cloned();
            if current.as_ref().map(|p| p.id) != before {
                s.f_labels.clear();
                s.f_module = None;
                s.f_priorities.clear();
                s.f_kinds.clear();
                s.archive = false;
                s.detail = None;
            }
            s.projects = projects;
            s.inbox = inbox;
            match &current {
                Some(p) => {
                    s.statuses = self.store.statuses(p.id).unwrap_or_default();
                    s.modules = self.store.modules(p.id).unwrap_or_default();
                    s.labels = self.store.labels(p.id).unwrap_or_default();
                    s.items = self.store.items(p.id, false).unwrap_or_default();
                    s.archived = if s.archive { self.store.items(p.id, true).unwrap_or_default() } else { Vec::new() };
                }
                None => {
                    s.statuses.clear();
                    s.modules.clear();
                    s.labels.clear();
                    s.items.clear();
                    s.archived.clear();
                }
            }
            s.project = current;
            // Filters on things that have since been deleted fall away.
            let labels: BTreeSet<Id> = s.labels.iter().map(|l| l.id).collect();
            s.f_labels.retain(|l| labels.contains(l));
            if s.f_module.is_some_and(|m| !s.modules.iter().any(|x| x.id == m)) {
                s.f_module = None;
            }
        }
        {
            let s = self.s.borrow();
            self.push_shell(&ui, &s);
            self.push_board(&ui, &s);
            self.push_overview(&ui, &s);
        }
        self.apply_theme();
        self.show_detail(false);
        if ui.global::<App>().get_composer_open() {
            self.show_draft();
        }
        // Once what is gone has left the screen.
        let ui = ui.as_weak();
        Timer::single_shot(Duration::from_millis(40), move || {
            if let Some(ui) = ui.upgrade() {
                keep_keyboard(&ui);
            }
        });
    }

    /// A project's tile for the theme and screen in use.
    /// `dark` is passed in so a list of projects asks the system about its theme once, not per row.
    fn tile(&self, dark: bool, project: &Project) -> Tile {
        self.tiles.borrow().tile(project, dark)
    }

    /// Reads the projects' pictures and draws them for the screen the window is on.
    fn load_icons(&self, ui: &MainWindow) {
        let scale = ui.window().scale_factor();
        match self.store.icons() {
            Ok(icons) => self.tiles.borrow_mut().load(&icons, scale),
            Err(e) => self.fail(format!("the projects' icons couldn't be read: {e}")),
        }
        self.tile_scale.set(scale);
    }

    fn change_icon(&self, id: Id, picture: Option<&[u8]>) {
        let changed = self.store.set_project_icon(id, picture);
        if changed.is_ok() {
            self.load_icons(&self.ui());
        }
        self.change(changed);
    }

    /// The projects' tiles: the row in the sidebar and the open project's own.
    fn push_projects(&self, ui: &MainWindow, s: &State) {
        let app = ui.global::<App>();
        let dark = self.dark(s.theme_mode);
        let rows: Vec<ProjectEntry> = s
            .projects
            .iter()
            .map(|p| {
                let tile = self.tile(dark, p);
                ProjectEntry {
                    id: p.id as i32,
                    name: p.name.as_str().into(),
                    key: p.key.as_str().into(),
                    colour: tile.colour,
                    open: 0,
                    letters: tile.letters,
                    ink: tile.ink,
                    picture: tile.picture,
                    has_picture: tile.has_picture,
                }
            })
            .collect();
        publish(app.get_projects(), rows, |a, b| a.id == b.id, |m| app.set_projects(m));
        let tile = s.project.as_ref().map(|p| self.tile(dark, p));
        app.set_project_has_picture(tile.as_ref().is_some_and(|t| t.has_picture));
        app.set_project_letters(tile.as_ref().map(|t| t.letters.clone()).unwrap_or_default());
        app.set_project_tint(tile.as_ref().map(|t| t.colour).unwrap_or_default());
        app.set_project_ink(tile.as_ref().map(|t| t.ink).unwrap_or_default());
        app.set_project_picture(tile.map(|t| t.picture).unwrap_or_default());
        // It shows the projects' tiles too.
        self.push_inbox(ui, s);
    }

    fn push_inbox(&self, ui: &MainWindow, s: &State) {
        let app = ui.global::<App>();
        let (today, now, dark) = (dates::today(), lane_core_now(), self.dark(s.theme_mode));
        let rows = |ask: Ask| -> Vec<InboxRow> {
            let wanted = s.inbox.iter().filter(|i| i.ask == ask);
            wanted
                .filter_map(|i| {
                    let project = s.projects.iter().find(|p| p.id == i.item.project_id)?;
                    let tile = self.tile(dark, project);
                    let (due, due_state) = due_parts(&i.item.due, &today);
                    Some(InboxRow {
                        id: i.item.id as i32,
                        title: i.item.title.as_str().into(),
                        about: format!("{}  ·  {}  ·  {}", i.item.key, project.name, i.status).into(),
                        review: ask == Ask::Review,
                        priority: i.item.priority.as_i64() as i32,
                        due: due_in_words(&due),
                        due_state,
                        when: dates::ago(i.since, now).into(),
                        colour: tile.colour,
                        letters: tile.letters,
                        ink: tile.ink,
                        picture: tile.picture,
                        has_picture: tile.has_picture,
                    })
                })
                .collect()
        };
        publish(app.get_inbox_decisions(), rows(Ask::Decision), |a, b| a.id == b.id, |m| app.set_inbox_decisions(m));
        publish(app.get_inbox_reviews(), rows(Ask::Review), |a, b| a.id == b.id, |m| app.set_inbox_reviews(m));
        app.set_inbox_count(s.inbox.len() as i32);
        self.settle_cursor(&app);
    }

    fn push_shell(&self, ui: &MainWindow, s: &State) {
        let app = ui.global::<App>();
        self.push_projects(ui, s);
        app.set_has_project(s.project.is_some());
        match &s.project {
            Some(p) => {
                app.set_project_id(p.id as i32);
                app.set_project_name(p.name.as_str().into());
                app.set_project_key(p.key.as_str().into());
                app.set_project_description(p.description.as_str().into());
                app.set_project_colour(hex_color(&p.colour));
            }
            None => {
                app.set_project_id(-1);
                app.set_project_name("".into());
                app.set_project_key("".into());
                app.set_project_description("".into());
            }
        }
        let modules: Vec<SideEntry> = s
            .modules
            .iter()
            .map(|m| SideEntry {
                id: m.id as i32,
                name: m.name.as_str().into(),
                colour: Default::default(),
                count: s.items.iter().filter(|i| i.module_id == Some(m.id)).count() as i32,
                active: s.f_module == Some(m.id),
            })
            .collect();
        publish(app.get_modules(), modules, |a, b| a.id == b.id, |m| app.set_modules(m));
        let labels: Vec<SideEntry> = s
            .labels
            .iter()
            .map(|l| SideEntry {
                id: l.id as i32,
                name: l.name.as_str().into(),
                colour: hex_color(&l.colour),
                count: s.items.iter().filter(|i| i.labels.contains(&l.id)).count() as i32,
                active: s.f_labels.contains(&l.id),
            })
            .collect();
        publish(app.get_labels(), labels, |a, b| a.id == b.id, |m| app.set_labels(m));
    }

    /// A card, and the labels it shows. They are joined when the card is given to the interface.
    fn card(&self, s: &State, item: &Item, today: &str) -> Card {
        let status = s.status(item.status_id);
        let chips = s.chips(&item.labels);
        let (due, due_state) = due_parts(&item.due, today);
        let mut module = s.module_name(item.module_id);
        // Beside both labels and a date there is less room for it.
        let most = if chips.is_empty() || due.is_empty() { 18 } else { 10 };
        if module.chars().count() > most {
            module = module.chars().take(most - 1).collect::<String>().trim_end().to_string() + "…";
        }
        let shown = labels_that_fit(&chips, &module, &due, item.comments);
        let card = CardData {
            id: item.id as i32,
            key: item.key.as_str().into(),
            title: item.title.as_str().into(),
            kind: item.kind.as_i64() as i32,
            priority: item.priority.as_i64() as i32,
            more_labels: (chips.len() - shown) as i32,
            labels: Default::default(),
            module: module.into(),
            due,
            due_state,
            comments: item.comments as i32,
            closed: status.is_some_and(|x| x.kind.is_closed()),
            status: status.map(|x| x.name.as_str()).unwrap_or_default().into(),
            status_kind: status.map_or(1, |x| x.kind.as_i64() as i32),
            archived: item.archived,
        };
        (card, chips.into_iter().take(shown).collect())
    }

    fn push_board(&self, ui: &MainWindow, s: &State) {
        let app = ui.global::<App>();
        let today = dates::today();
        let view = s.view();
        let mut shown = 0;
        let columns: Vec<Column> = s
            .statuses
            .iter()
            .map(|status| {
                let mut cards: Vec<&Item> = view.iter().filter(|i| i.status_id == status.id && s.passes(i)).collect();
                cards.sort_by(|a, b| a.position.total_cmp(&b.position));
                shown += cards.len();
                Column {
                    id: status.id as i32,
                    name: status.name.as_str().into(),
                    kind: status.kind.as_i64() as i32,
                    cards: cards.into_iter().map(|i| self.card(s, i, &today)).chain([(CardData { id: -1, ..Default::default() }, Vec::new())]).collect(),
                }
            })
            .collect();
        // Only what differs from what is on screen is given to the interface. After one item changes
        // that is a card or two.
        let mut drawn = self.board.borrow_mut();
        if columns.iter().map(|c| c.id).eq(drawn.iter().map(|(c, _)| c.id)) {
            for (i, (column, (was, cards))) in columns.into_iter().zip(drawn.iter_mut()).enumerate() {
                revise(cards, &was.cards, &column.cards, |a, b| a.0.id == b.0.id, card_data);
                if (&was.name, was.kind, was.count()) != (&column.name, column.kind, column.count()) {
                    self.columns.set_row_data(i, column.data(cards));
                }
                *was = column;
            }
        } else {
            *drawn = columns
                .into_iter()
                .map(|c| {
                    let cards = Rc::new(VecModel::from(c.cards.iter().map(card_data).collect::<Vec<_>>()));
                    (c, cards)
                })
                .collect();
            self.columns.set_vec(drawn.iter().map(|(c, cards)| c.data(cards)).collect::<Vec<_>>());
        }
        drop(drawn);
        if app.get_page() == LIST {
            self.push_list();
        }
        app.set_shown(shown as i32);
        app.set_total(view.len() as i32);
        app.set_showing_archive(s.archive);
        self.settle_cursor(&app);

        let mut parts: Vec<String> = Vec::new();
        if s.archive {
            parts.push("Archived items".into());
        }
        let names = |ids: &BTreeSet<Id>| s.labels.iter().filter(|l| ids.contains(&l.id)).map(|l| l.name.clone()).collect::<Vec<_>>().join(", ");
        if !s.f_labels.is_empty() {
            parts.push(format!("Label: {}", names(&s.f_labels)));
        }
        if let Some(m) = s.f_module {
            parts.push(format!("Module: {}", s.module_name(Some(m))));
        }
        if !s.f_priorities.is_empty() {
            parts.push(format!(
                "Priority: {}",
                Priority::ALL.iter().filter(|p| s.f_priorities.contains(&p.as_i64())).map(|p| p.label()).collect::<Vec<_>>().join(", ")
            ));
        }
        if !s.f_kinds.is_empty() {
            parts.push(format!("Type: {}", Kind::ALL.iter().filter(|k| s.f_kinds.contains(&k.as_i64())).map(|k| k.label()).collect::<Vec<_>>().join(", ")));
        }
        app.set_filter_text(parts.join("  ·  ").into());
    }

    /// The list page's lines, from what the board shows. Only done while that page is open.
    fn push_list(&self) {
        let board = self.board.borrow();
        let s = self.s.borrow();
        let items: HashMap<i32, &Item> = s.items.iter().chain(&s.archived).map(|i| (i.id as i32, i)).collect();
        // Here the module and date have columns of their own, so there is room for more than on a card.
        let roomy = |(card, chips): &Card| -> Card {
            let Some(item) = items.get(&card.id) else { return (card.clone(), chips.clone()) };
            let mut chips = s.chips(&item.labels);
            let shown = labels_that_fit(&chips, "", "", 0);
            let more_labels = (chips.len() - shown) as i32;
            chips.truncate(shown);
            (CardData { module: s.module_name(item.module_id).into(), more_labels, ..card.clone() }, chips)
        };
        let line = |column: &Column, heading: bool, card: Card| Line {
            heading,
            first: heading && column.id == board[0].0.id,
            column: column.id,
            name: if heading { column.name.clone() } else { Default::default() },
            kind: column.kind,
            count: if heading { column.count() as i32 } else { 0 },
            card,
        };
        let lines: Vec<Line> = board
            .iter()
            .flat_map(|(c, _)| {
                let cards = c.cards[..c.count()].iter().map(|card| line(c, false, roomy(card)));
                std::iter::once(line(c, true, Default::default())).chain(cards)
            })
            .collect();
        let mut was = self.lines.borrow_mut();
        revise(&self.list, &was, &lines, |a, b| (a.heading, a.column, a.card.0.id) == (b.heading, b.column, b.card.0.id), Line::data);
        *was = lines;
    }

    fn activity_row(a: &lane_core::Activity, now: i64) -> ActivityRow {
        ActivityRow {
            id: a.id as i32,
            keeps_text: a.keeps_text,
            item_id: a.item_id.map_or(-1, |id| id as i32),
            key: a.item_key.as_str().into(),
            title: a.item_title.as_str().into(),
            actor: a.actor.as_str().into(),
            initial: initial(&a.actor),
            you: a.actor == ME,
            text: a.text.as_str().into(),
            when: dates::ago(a.created_at, now).into(),
        }
    }

    fn push_overview(&self, ui: &MainWindow, s: &State) {
        let app = ui.global::<App>();
        let today = dates::today();
        let week = dates::add_days(&today, 7);
        let open: Vec<&Item> = s.items.iter().filter(|i| !s.closed(i)).collect();
        let started = open.iter().filter(|i| s.status(i.status_id).is_some_and(|x| matches!(x.kind, StatusKind::Started | StatusKind::Review))).count();
        let overdue = open.iter().filter(|i| i.due.as_deref().is_some_and(|d| d < today.as_str())).count();
        let soon = open.iter().filter(|i| i.due.as_deref().is_some_and(|d| d >= today.as_str() && d <= week.as_str())).count();
        let done = s.items.iter().filter(|i| s.status(i.status_id).is_some_and(|x| x.kind == StatusKind::Done)).count();
        let tile = |label: &str, value: usize, tone: i32| StatTile { label: label.into(), value: value.to_string().into(), tone };
        let stats = vec![
            tile("Open", open.len(), 0),
            tile("In progress", started, 0),
            tile("Due this week", soon, 0),
            tile("Overdue", overdue, if overdue > 0 { 2 } else { 0 }),
            tile("Done", done, 0),
        ];
        publish(app.get_stats(), stats, |_, _| true, |m| app.set_stats(m));

        let total = s.items.len().max(1) as f32;
        let segments: Vec<Segment> = s
            .statuses
            .iter()
            .map(|st| (st, s.items.iter().filter(|i| i.status_id == st.id).count()))
            .filter(|(_, n)| *n > 0)
            .map(|(st, n)| Segment { name: st.name.as_str().into(), kind: st.kind.as_i64() as i32, count: n as i32, share: n as f32 / total })
            .collect();
        publish(app.get_segments(), segments, |_, _| true, |m| app.set_segments(m));

        let progress: Vec<ModuleProgress> = s
            .modules
            .iter()
            .map(|m| {
                let mine: Vec<&Item> =
                    s.items.iter().filter(|i| i.module_id == Some(m.id) && s.status(i.status_id).is_none_or(|x| x.kind != StatusKind::Cancelled)).collect();
                let done = mine.iter().filter(|i| s.closed(i)).count();
                ModuleProgress { id: m.id as i32, name: m.name.as_str().into(), done: done as i32, total: mine.len() as i32 }
            })
            .filter(|m| m.total > 0)
            .collect();
        publish(app.get_module_progress(), progress, |_, _| true, |m| app.set_module_progress(m));

        let now = lane_core_now();
        let activity = s.project.as_ref().and_then(|p| self.store.activity(p.id, 12).ok()).unwrap_or_default();
        let rows: Vec<ActivityRow> = activity
            .iter()
            .map(|a| {
                let mut row = Self::activity_row(a, now);
                // Across a whole project the line names its item: "moved GO-3 to Done".
                if let Some(text) = name_item(&a.text, &a.item_key) {
                    row.text = text.into();
                    row.key = "".into();
                }
                row
            })
            .collect();
        publish(app.get_activity(), rows, |a, b| a.id == b.id, |m| app.set_activity(m));
    }

    // ─── Shell actions ─────────────────────────────────────────────────────

    fn navigate(&self, page: i32) {
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_page(page);
        match page {
            SETTINGS => {
                self.show_backups();
                self.show_sync();
            }
            _ => self.save("page", &page.to_string()),
        }
        if page == LIST {
            self.push_list();
        }
        if page == INBOX {
            // How long things have waited is worked out again each time it is opened.
            self.push_inbox(&ui, &self.s.borrow());
        }
        // An item that is on this page too stays marked. Otherwise the arrows start at the top.
        let id = app.get_cursor_id();
        if !self.places(&app).iter().any(|(_, items)| items.iter().any(|(_, i)| *i == id)) {
            Self::set_cursor(&app, -1, (-1, -1));
        }
        self.settle_cursor(&app);
        Self::follow_cursor(&app);
    }

    fn toggle_sidebar(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let hidden = !app.get_sidebar_hidden();
        app.set_sidebar_hidden(hidden);
        self.save("sidebar", if hidden { "hidden" } else { "shown" });
    }

    /// Opens a project the user picked: from a page that isn't about one, that means its board.
    fn switch_project(&self, id: Id) {
        self.select_project(id);
        let ui = self.ui();
        let app = ui.global::<App>();
        if matches!(app.get_page(), SETTINGS | INBOX) {
            self.navigate(BOARD);
        }
    }

    fn select_project(&self, id: Id) {
        if self.s.borrow().project.as_ref().is_some_and(|p| p.id == id) {
            return;
        }
        self.flush_detail();
        let Ok(project) = self.store.project(id) else { return };
        {
            let mut s = self.s.borrow_mut();
            s.project = Some(project);
            s.f_labels.clear();
            s.f_module = None;
            s.f_priorities.clear();
            s.f_kinds.clear();
            s.archive = false;
            s.detail = None;
        }
        self.save("current_project", &id.to_string());
        Self::set_cursor(&self.ui().global::<App>(), -1, (-1, -1));
        self.reload();
    }

    fn toggle_label(&self, id: Id) {
        {
            let mut s = self.s.borrow_mut();
            if !s.f_labels.remove(&id) {
                s.f_labels.insert(id);
            }
        }
        self.show_items();
        self.filter();
    }

    fn toggle_module(&self, id: Id) {
        {
            let mut s = self.s.borrow_mut();
            s.f_module = if s.f_module == Some(id) { None } else { Some(id) };
        }
        self.show_items();
        self.filter();
    }

    /// Filtering picks a board or list to look at, if a page without one is showing.
    fn show_items(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if !matches!(app.get_page(), BOARD | LIST) {
            app.set_page(BOARD);
        }
    }

    fn toggle_archive(&self) {
        {
            let mut s = self.s.borrow_mut();
            s.archive = !s.archive;
        }
        self.show_items();
        self.reload();
    }

    /// Shows the items again after the filters changed. They are in memory, so nothing is read.
    fn filter(&self) {
        let ui = self.ui();
        let s = self.s.borrow();
        self.push_shell(&ui, &s);
        self.push_board(&ui, &s);
    }

    fn clear_filters(&self) {
        {
            let mut s = self.s.borrow_mut();
            s.f_labels.clear();
            s.f_module = None;
            s.f_priorities.clear();
            s.f_kinds.clear();
            s.archive = false;
        }
        self.filter();
    }

    fn drop_item(&self, id: Id, column: Id, before: Id) {
        // Dropped where it already was: nothing to record.
        let unchanged = {
            let s = self.s.borrow();
            let mut cards: Vec<&Item> = s.items.iter().filter(|i| i.status_id == column).collect();
            cards.sort_by(|a, b| a.position.total_cmp(&b.position));
            let at = cards.iter().position(|i| i.id == id);
            let next = at.and_then(|at| cards.get(at + 1)).map_or(-1, |i| i.id);
            at.is_some() && (before == id || before == next)
        };
        if unchanged {
            return;
        }
        self.change(self.store.move_item(id, column, (before >= 0).then_some(before), ME));
    }

    // ─── The keyboard's place on the page ──────────────────────────────────

    /// The items the arrow keys move through, by column, each with its line there. Everything but
    /// the board is one column.
    fn places(&self, app: &App) -> Vec<(i32, Vec<(i32, i32)>)> {
        let numbered = |ids: Vec<i32>| ids.into_iter().enumerate().map(|(i, id)| (i as i32, id)).collect();
        match app.get_page() {
            BOARD => self.board.borrow().iter().map(|(c, _)| (c.id, numbered(c.cards[..c.count()].iter().map(|(card, _)| card.id).collect()))).collect(),
            LIST => {
                let lines = self.lines.borrow();
                vec![(-1, lines.iter().enumerate().filter(|(_, l)| !l.heading).map(|(i, l)| (i as i32, l.card.0.id)).collect())]
            }
            INBOX => {
                let (decisions, reviews) = (app.get_inbox_decisions(), app.get_inbox_reviews());
                let view = if decisions.row_count() > 0 && reviews.row_count() > 0 { app.get_inbox_view() } else { 0 };
                let shown = |rows: ModelRc<InboxRow>, hidden_in: i32| rows.iter().filter(move |_| view != hidden_in).map(|r| r.id).collect::<Vec<_>>();
                vec![(-1, numbered([shown(decisions, 2), shown(reviews, 1)].concat()))]
            }
            _ => Vec::new(),
        }
    }

    fn set_cursor(app: &App, column: i32, (row, id): (i32, i32)) {
        app.set_cursor_column(column);
        app.set_cursor_row(row);
        app.set_cursor_id(id);
    }

    /// Has the page scroll to the cursor's item.
    fn follow_cursor(app: &App) {
        app.set_cursor_follow(app.get_cursor_follow() + 1);
    }

    /// Finds the cursor's item again after the page changed. If it is gone, the one that took its
    /// place is next.
    fn settle_cursor(&self, app: &App) {
        let id = app.get_cursor_id();
        if id < 0 {
            return;
        }
        let places = self.places(app);
        if let Some((column, place)) = places.iter().find_map(|(c, items)| items.iter().find(|(_, i)| *i == id).map(|p| (*c, *p))) {
            Self::set_cursor(app, column, place);
            return;
        }
        let was = app.get_cursor_row();
        let near = places
            .iter()
            .find(|(c, _)| *c == app.get_cursor_column())
            .and_then(|(c, items)| Some((*c, *items.iter().find(|(r, _)| *r >= was).or(items.last())?)));
        match near {
            Some((column, place)) => Self::set_cursor(app, column, place),
            None => Self::set_cursor(app, -1, (-1, -1)),
        }
    }

    fn move_cursor(&self, way: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let places = self.places(&app);
        let id = app.get_cursor_id();
        let at = places.iter().enumerate().find_map(|(c, (_, items))| items.iter().position(|(_, i)| *i == id).map(|r| (c, r)));
        let to = match at {
            None => places.iter().position(|(_, items)| !items.is_empty()).map(|c| (c, 0)),
            Some((c, r)) => {
                let last = places[c].1.len() - 1;
                // Sideways skips columns with nothing in them.
                let beside = |c: usize| (c, r.min(places[c].1.len().saturating_sub(1)));
                match way {
                    "up" => Some((c, r.saturating_sub(1))),
                    "down" => Some((c, (r + 1).min(last))),
                    "page-up" => Some((c, r.saturating_sub(8))),
                    "page-down" => Some((c, (r + 8).min(last))),
                    "first" => Some((c, 0)),
                    "last" => Some((c, last)),
                    "left" => (0..c).rev().find(|&c| !places[c].1.is_empty()).map(beside),
                    "right" => (c + 1..places.len()).find(|&c| !places[c].1.is_empty()).map(beside),
                    _ => None,
                }
            }
        };
        if let Some((c, r)) = to {
            Self::set_cursor(&app, places[c].0, places[c].1[r]);
        }
        app.set_cursor_shown(app.get_cursor_id() >= 0);
        Self::follow_cursor(&app);
    }

    fn open_at_cursor(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_cursor_shown() && app.get_cursor_id() >= 0 {
            self.open_item(app.get_cursor_id() as Id);
            app.set_cursor_shown(true);
        }
    }

    /// Carries the item the cursor is on one place over the board.
    fn carry(&self, way: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_page() != BOARD || !app.get_cursor_shown() || self.s.borrow().archive {
            return;
        }
        let places = self.places(&app);
        let id = app.get_cursor_id();
        let Some((c, r)) = places.iter().enumerate().find_map(|(c, (_, items))| items.iter().position(|(_, i)| *i == id).map(|r| (c, r))) else { return };
        // The place is given by the card it goes before, or -1 for the end.
        let before = |c: usize, r: usize| places[c].1.get(r).map_or(-1, |(_, id)| *id as Id);
        let to = match way {
            "up" if r > 0 => Some((c, before(c, r - 1))),
            "down" if r + 1 < places[c].1.len() => Some((c, before(c, r + 2))),
            "left" if c > 0 => Some((c - 1, before(c - 1, r))),
            "right" if c + 1 < places.len() => Some((c + 1, before(c + 1, r))),
            _ => None,
        };
        if let Some((c, before)) = to {
            self.drop_item(id as Id, places[c].0 as Id, before);
            Self::follow_cursor(&app);
        }
    }

    // ─── Menus ─────────────────────────────────────────────────────────────

    fn open_menu(&self, menu: Menu, items: Vec<MenuEntry>, x: f32, y: f32, sticky: bool) {
        {
            let mut s = self.s.borrow_mut();
            s.menu = menu;
            s.menu_at = (x, y);
        }
        let ui = self.ui();
        let menus = ui.global::<Menus>();
        menus.set_items(model(items));
        menus.set_x(x);
        menus.set_y(y);
        menus.set_sticky(sticky);
        menus.set_open(true);
        ui.global::<App>().set_menu_open(true);
    }

    fn close_menu(&self) {
        let ui = self.ui();
        ui.global::<Menus>().set_open(false);
        ui.global::<App>().set_menu_open(false);
    }

    fn project_menu(&self, x: f32, y: f32) {
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let s = self.s.borrow();
        let current = s.project.as_ref().map(|p| p.id);
        let dark = self.dark(s.theme_mode);
        let mut items = vec![head("Projects")];
        for (i, p) in s.projects.iter().enumerate() {
            let tile = self.tile(dark, p);
            items.push(MenuEntry {
                glyph: 5,
                colour: tile.colour,
                letters: tile.letters,
                ink: tile.ink,
                picture: tile.picture,
                has_picture: tile.has_picture,
                check: tick(current == Some(p.id)),
                keys: if i < 9 { format!("Ctrl {}", i + 1).into() } else { "".into() },
                ..entry("project", p.id, &p.name)
            });
        }
        items.push(MenuEntry { icon: icons.get_plus(), ..entry("project-new", 0, "New project") });
        if let Some(id) = current {
            items.push(line());
            items.push(MenuEntry { icon: icons.get_pencil(), ..entry("project-edit", id, "Name, key and colour") });
            let has_icon = s.project.as_ref().is_some_and(|p| p.icon.is_some());
            items.push(MenuEntry { icon: icons.get_picture(), ..entry("project-icon", id, if has_icon { "Change icon…" } else { "Choose icon…" }) });
            if has_icon {
                items.push(MenuEntry { icon: icons.get_close(), ..entry("project-icon-remove", id, "Remove icon") });
            }
            items.push(MenuEntry { icon: icons.get_info(), ..entry("project-describe", id, "Description") });
            items.push(MenuEntry { icon: icons.get_trash(), danger: true, ..entry("project-delete", id, "Delete project") });
        }
        drop(s);
        self.open_menu(Menu::Project, items, x, y, false);
    }

    fn label_menu(&self, id: Id, x: f32, y: f32) {
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let items = vec![
            MenuEntry { icon: icons.get_pencil(), ..entry("label-edit", id, "Name and colour") },
            MenuEntry { icon: icons.get_trash(), danger: true, ..entry("label-delete", id, "Delete label") },
        ];
        self.open_menu(Menu::Label(id), items, x, y, false);
    }

    fn module_menu(&self, id: Id, x: f32, y: f32) {
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let items = vec![
            MenuEntry { icon: icons.get_pencil(), ..entry("module-rename", id, "Rename") },
            MenuEntry { icon: icons.get_trash(), danger: true, ..entry("module-delete", id, "Delete module") },
        ];
        self.open_menu(Menu::Module(id), items, x, y, false);
    }

    fn column_menu(&self, id: Id, x: f32, y: f32) {
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let s = self.s.borrow();
        let Some(at) = s.statuses.iter().position(|st| st.id == id) else { return };
        let kind = s.statuses[at].kind;
        let mut items = vec![MenuEntry { icon: icons.get_pencil(), ..entry("column-rename", id, "Rename") }, line(), head("Items here are")];
        for k in StatusKind::ALL {
            items.push(MenuEntry { glyph: 1, glyph_value: k.as_i64() as i32, check: tick(k == kind), ..entry("column-kind", k.as_i64(), k.label()) });
        }
        items.push(line());
        if at > 0 {
            items.push(MenuEntry { icon: icons.get_arrow_left(), ..entry("column-left", id, "Move left") });
        }
        if at + 1 < s.statuses.len() {
            items.push(MenuEntry { icon: icons.get_arrow_right(), ..entry("column-right", id, "Move right") });
        }
        if s.statuses.len() > 1 {
            items.push(MenuEntry { icon: icons.get_trash(), danger: true, ..entry("column-delete", id, "Delete column") });
        }
        drop(s);
        self.open_menu(Menu::Column(id), items, x, y, false);
    }

    fn view_menu(&self, x: f32, y: f32) {
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let s = self.s.borrow();
        let mut items = vec![head("Show only priority")];
        for p in Priority::ALL {
            items.push(MenuEntry {
                glyph: 2,
                glyph_value: p.as_i64() as i32,
                check: tick(s.f_priorities.contains(&p.as_i64())),
                ..entry("f-priority", p.as_i64(), p.label())
            });
        }
        items.push(line());
        items.push(head("Show only type"));
        for k in Kind::ALL {
            items.push(MenuEntry {
                glyph: 3,
                glyph_value: k.as_i64() as i32,
                check: tick(s.f_kinds.contains(&k.as_i64())),
                ..entry("f-kind", k.as_i64(), k.label())
            });
        }
        items.push(line());
        if s.filtered() {
            items.push(MenuEntry { icon: icons.get_close(), ..entry("f-clear", 0, "Clear filters") });
        }
        items.push(MenuEntry { icon: icons.get_archive(), ..entry("archive", 0, if s.archive { "Back to the board" } else { "Show archived items" }) });
        drop(s);
        self.open_menu(Menu::View, items, x, y, true);
    }

    fn item_actions(&self, item: &Item) -> Vec<MenuEntry> {
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        vec![
            MenuEntry { icon: icons.get_copy(), ..entry("copy-key", item.id, "Copy key") },
            if item.archived {
                MenuEntry { icon: icons.get_restore(), ..entry("restore", item.id, "Restore") }
            } else {
                MenuEntry { icon: icons.get_archive(), ..entry("archive-item", item.id, "Archive") }
            },
            MenuEntry { icon: icons.get_trash(), danger: true, ..entry("delete", item.id, "Delete") },
        ]
    }

    fn card_menu(&self, id: Id, x: f32, y: f32) {
        let Ok(item) = self.store.item(id) else { return };
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let mut items = vec![MenuEntry { icon: icons.get_return(), ..entry("open", id, "Open") }, line()];
        if !item.archived {
            let status_kind = self.s.borrow().status(item.status_id).map_or(1, |s| s.kind.as_i64() as i32);
            items.extend([
                MenuEntry { glyph: 1, glyph_value: status_kind, ..entry("pick-status", id, "Status") },
                MenuEntry { glyph: 2, glyph_value: item.priority.as_i64() as i32, ..entry("pick-priority", id, "Priority") },
                MenuEntry { icon: icons.get_label(), ..entry("pick-labels", id, "Labels") },
                MenuEntry { icon: icons.get_module(), ..entry("pick-module", id, "Module") },
                MenuEntry { icon: icons.get_calendar(), ..entry("pick-due", id, "Due date") },
                line(),
            ]);
        }
        items.extend(self.item_actions(&item));
        self.open_menu(Menu::Card(id), items, x, y, false);
    }

    fn more_menu(&self, x: f32, y: f32) {
        let Some(id) = self.s.borrow().detail else { return };
        let Ok(item) = self.store.item(id) else { return };
        self.open_menu(Menu::More(id), self.item_actions(&item), x, y, false);
    }

    fn fields(&self, target: Target) -> Option<Fields> {
        match target {
            Target::Item(id) => self.store.item(id).ok().map(|i| Fields::of(&i)),
            Target::Draft => Some(self.s.borrow().draft.clone()),
        }
    }

    /// The chooser for one field of an item or of the new-item form.
    fn field_menu(&self, target: Target, field: &str, x: f32, y: f32) {
        let Some(now) = self.fields(target) else { return };
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let s = self.s.borrow();
        let (name, items, sticky): (&'static str, Vec<MenuEntry>, bool) = match field {
            "status" => (
                "status",
                s.statuses
                    .iter()
                    .map(|st| MenuEntry {
                        glyph: 1,
                        glyph_value: st.kind.as_i64() as i32,
                        check: tick(st.id == now.status_id),
                        ..entry("status", st.id, &st.name)
                    })
                    .collect(),
                false,
            ),
            "priority" => (
                "priority",
                Priority::ALL
                    .iter()
                    .map(|p| MenuEntry {
                        glyph: 2,
                        glyph_value: p.as_i64() as i32,
                        check: tick(*p == now.priority),
                        ..entry("priority", p.as_i64(), p.label())
                    })
                    .collect(),
                false,
            ),
            "kind" => (
                "kind",
                Kind::ALL
                    .iter()
                    .map(|k| MenuEntry { glyph: 3, glyph_value: k.as_i64() as i32, check: tick(*k == now.kind), ..entry("kind", k.as_i64(), k.label()) })
                    .collect(),
                false,
            ),
            "module" => {
                let mut items = vec![MenuEntry { check: tick(now.module_id.is_none()), ..entry("module", 0, "No module") }];
                items.extend(s.modules.iter().map(|m| MenuEntry {
                    icon: icons.get_module(),
                    check: tick(now.module_id == Some(m.id)),
                    ..entry("module", m.id, &m.name)
                }));
                items.push(line());
                items.push(MenuEntry { icon: icons.get_plus(), ..entry("module-new", 0, "New module") });
                ("module", items, false)
            }
            "labels" => {
                let mut items: Vec<MenuEntry> = s
                    .labels
                    .iter()
                    .map(|l| MenuEntry { glyph: 4, colour: hex_color(&l.colour), check: tick(now.labels.contains(&l.id)), ..entry("label", l.id, &l.name) })
                    .collect();
                if !items.is_empty() {
                    items.push(line());
                }
                items.push(MenuEntry { icon: icons.get_plus(), ..entry("label-new", 0, "New label") });
                ("labels", items, true)
            }
            "due" => {
                drop(s);
                self.close_menu();
                self.open_calendar(target, &now, x, y);
                return;
            }
            _ => return,
        };
        drop(s);
        self.open_menu(Menu::Field(target, name), items, x, y, sticky);
    }

    /// Sets one field of an item, or of the new-item form.
    fn set_field(&self, target: Target, change: impl FnOnce(&mut Fields)) {
        match target {
            Target::Item(id) => {
                let Ok(item) = self.store.item(id) else { return };
                let before = Fields::of(&item);
                let mut after = before.clone();
                change(&mut after);
                let patch = ItemPatch {
                    status_id: (after.status_id != before.status_id).then_some(after.status_id),
                    priority: (after.priority != before.priority).then_some(after.priority),
                    kind: (after.kind != before.kind).then_some(after.kind),
                    module_id: (after.module_id != before.module_id).then_some(after.module_id),
                    due: (after.due != before.due).then(|| after.due.clone()),
                    // Only the difference, so a label an agent adds at the same moment stays.
                    add_labels: after.labels.iter().filter(|l| !before.labels.contains(l)).copied().collect(),
                    remove_labels: before.labels.iter().filter(|l| !after.labels.contains(l)).copied().collect(),
                    ..Default::default()
                };
                self.change(self.store.update_item(id, patch, ME));
            }
            Target::Draft => {
                change(&mut self.s.borrow_mut().draft);
                self.show_draft();
            }
        }
    }

    fn menu_chosen(self: &Rc<Self>, id: &str, value: Id) {
        let (menu, (x, y)) = {
            let s = self.s.borrow();
            (s.menu, s.menu_at)
        };
        match (menu, id) {
            (Menu::Project, "project") => self.switch_project(value),
            (Menu::Project, "project-new") => self.ask_new_project(),
            (Menu::Project, "project-edit") => self.ask_edit_project(value),
            (Menu::Project, "project-icon") => self.ask_icon(value),
            (Menu::Project, "project-icon-remove") => {
                self.change_icon(value, None);
            }
            (Menu::Project, "project-describe") => self.ask_describe_project(value),
            (Menu::Project, "project-delete") => self.ask_delete_project(value),

            (Menu::Label(_), "label-edit") => self.ask_edit_label(value),
            (Menu::Label(_), "label-delete") => self.ask_delete_label(value),
            (Menu::Module(_), "module-rename") => self.ask_rename_module(value),
            (Menu::Module(_), "module-delete") => self.ask_delete_module(value),

            (Menu::Column(_), "column-rename") => self.ask_rename_column(value),
            (Menu::Column(column), "column-kind") => {
                self.change(self.store.update_status(column, None, Some(StatusKind::from_i64(value))));
            }
            (Menu::Column(_), "column-left") => {
                self.change(self.store.shift_status(value, -1));
            }
            (Menu::Column(_), "column-right") => {
                self.change(self.store.shift_status(value, 1));
            }
            (Menu::Column(_), "column-delete") => self.ask_delete_column(value),

            (Menu::View, "f-priority") => {
                {
                    let mut s = self.s.borrow_mut();
                    if !s.f_priorities.remove(&value) {
                        s.f_priorities.insert(value);
                    }
                }
                self.filter();
                self.view_menu(x, y);
            }
            (Menu::View, "f-kind") => {
                {
                    let mut s = self.s.borrow_mut();
                    if !s.f_kinds.remove(&value) {
                        s.f_kinds.insert(value);
                    }
                }
                self.filter();
                self.view_menu(x, y);
            }
            (Menu::View, "f-clear") => {
                self.close_menu();
                let archive = self.s.borrow().archive;
                self.clear_filters();
                if archive {
                    self.s.borrow_mut().archive = true;
                    self.reload();
                }
            }
            (Menu::View, "archive") => {
                self.close_menu();
                self.toggle_archive();
            }

            (Menu::Card(_), "open") => self.open_item(value),
            (Menu::Card(item), "pick-status") => self.field_menu(Target::Item(item), "status", x, y),
            (Menu::Card(item), "pick-priority") => self.field_menu(Target::Item(item), "priority", x, y),
            (Menu::Card(item), "pick-labels") => self.field_menu(Target::Item(item), "labels", x, y),
            (Menu::Card(item), "pick-module") => self.field_menu(Target::Item(item), "module", x, y),
            (Menu::Card(item), "pick-due") => self.field_menu(Target::Item(item), "due", x, y),
            (Menu::Card(_) | Menu::More(_), "copy-key") => {
                if let Ok(item) = self.store.item(value) {
                    if self.shell.copy_text(&item.key) {
                        self.notice(&format!("{} copied", item.key), 0);
                    } else {
                        self.fail("Couldn't reach the clipboard");
                    }
                }
            }
            (Menu::Card(_) | Menu::More(_), "archive-item") => {
                if let Some(item) = self.change(self.store.set_archived(value, true, ME)) {
                    self.notice(&format!("{} archived. It's under View options, Show archived items.", item.key), 0);
                }
            }
            (Menu::Card(_) | Menu::More(_), "restore") => {
                if let Some(item) = self.change(self.store.set_archived(value, false, ME)) {
                    self.notice(&format!("{} is back on the board", item.key), 0);
                }
            }
            (Menu::Card(_) | Menu::More(_), "delete") => self.ask_delete_item(value),

            (Menu::Field(target, "status"), "status") => self.set_field(target, |f| f.status_id = value),
            (Menu::Field(target, "priority"), "priority") => self.set_field(target, |f| f.priority = Priority::from_i64(value)),
            (Menu::Field(target, "kind"), "kind") => self.set_field(target, |f| f.kind = Kind::from_i64(value)),
            (Menu::Field(target, "module"), "module") => self.set_field(target, |f| f.module_id = (value > 0).then_some(value)),
            (Menu::Field(target, "module"), "module-new") => self.ask_new_module(Some(target)),
            (Menu::Field(target, "labels"), "label") => {
                self.set_field(target, |f| {
                    if let Some(at) = f.labels.iter().position(|l| *l == value) {
                        f.labels.remove(at);
                    } else {
                        f.labels.push(value);
                    }
                });
                // The menu stays open for more: show the new ticks.
                self.field_menu(target, "labels", x, y);
            }
            (Menu::Field(target, "labels"), "label-new") => {
                self.close_menu();
                self.ask_new_label(Some(target));
            }
            _ => {}
        }
    }

    // ─── The item panel ────────────────────────────────────────────────────

    fn open_item(&self, id: Id) {
        self.flush_detail();
        let Ok(item) = self.store.item(id) else {
            self.fail("That item no longer exists");
            return;
        };
        if self.s.borrow().project.as_ref().is_none_or(|p| p.id != item.project_id) {
            self.select_project(item.project_id);
        }
        let was = self.s.borrow_mut().detail.replace(id);
        let ui = self.ui();
        let app = ui.global::<App>();
        // One being written on the item that is already open stays.
        if was != Some(id) {
            app.set_comment_draft("".into());
        }
        // The arrow keys go on from here.
        app.set_cursor_id(id as i32);
        app.set_cursor_shown(false);
        self.settle_cursor(&app);
        if app.get_page() == SETTINGS {
            app.set_page(BOARD);
        }
        self.show_detail(true);
    }

    fn close_detail(&self) {
        self.flush_detail();
        self.s.borrow_mut().detail = None;
        self.show_detail(false);
    }

    fn detail_data(&self, s: &State, f: &Fields, today: &str) -> DetailData {
        let status = s.status(f.status_id);
        let (due, due_state) = match &f.due {
            Some(d) => (SharedString::from(dates::long(d)), due_parts(&f.due, today).1),
            None => (SharedString::new(), 0),
        };
        DetailData {
            kind: f.kind.as_i64() as i32,
            kind_name: f.kind.label().into(),
            priority: f.priority.as_i64() as i32,
            priority_name: f.priority.label().into(),
            status: status.map(|x| x.name.as_str()).unwrap_or_default().into(),
            status_kind: status.map_or(1, |x| x.kind.as_i64() as i32),
            module: s.module_name(f.module_id).into(),
            labels: model(s.chips(&f.labels)),
            due,
            due_state,
            ..Default::default()
        }
    }

    /// Fills the panel from the store. `fresh` replaces the title and description being edited;
    /// otherwise they're only replaced when the user hasn't changed them.
    fn show_detail(&self, fresh: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let app = ui.global::<App>();
        let item = self.s.borrow().detail.and_then(|id| self.store.item(id).ok());
        let Some(item) = item else {
            self.s.borrow_mut().detail = None;
            app.set_detail_open(false);
            app.set_open_id(-1);
            return;
        };
        let now = lane_core_now();
        let today = dates::today();
        let mut s = self.s.borrow_mut();
        let closed = s.closed(&item);
        let mut data = self.detail_data(&s, &Fields::of(&item), &today);
        data.id = item.id as i32;
        data.key = item.key.as_str().into();
        data.created = dates::stamp(item.created_at, now).into();
        data.updated = dates::ago(item.updated_at, now).into();
        data.archived = item.archived;
        let waiting = s.labels.iter().any(|l| l.is_waiting() && item.labels.contains(&l.id));
        data.ask = match s.status(item.status_id).and_then(|x| Ask::of(x.kind, waiting)).filter(|_| !item.archived) {
            None => 0,
            Some(Ask::Decision) => 1,
            Some(Ask::Review) => 2,
        };
        if closed {
            data.due_state = data.due_state.min(1);
        }
        app.set_detail(data);
        if fresh || app.get_detail_title() == s.loaded_title.as_str() {
            app.set_detail_title(item.title.as_str().into());
        }
        if fresh || app.get_detail_description() == s.loaded_description.as_str() {
            app.set_detail_description(item.description.as_str().into());
        }
        // The description is only read and laid out again when it is another one.
        let same_text = !fresh && s.blocks_from.as_ref().is_some_and(|(id, text)| *id == item.id && *text == item.description);
        s.loaded_title = item.title.clone();
        s.loaded_description = item.description.clone();
        if !same_text {
            s.blocks_from = Some((item.id, item.description.clone()));
        }
        drop(s);

        if !same_text {
            let blocks: Vec<MdBlock> = md::blocks(&item.description)
                .into_iter()
                .map(|b| MdBlock {
                    kind: b.kind,
                    rich: slint::StyledText::from_markdown(&b.text).unwrap_or_else(|_| slint::StyledText::from_plain_text(&b.text)),
                    text: b.text.into(),
                    level: b.level,
                    checked: b.checked,
                    line: b.line as i32,
                })
                .collect();
            // Ticking a box changes one block: the others stay as they are, and so does what has
            // the keyboard. A box that says something else is another box.
            if fresh {
                app.set_detail_blocks(model(blocks));
            } else {
                publish(app.get_detail_blocks(), blocks, |a, b| a.kind == b.kind && a.text == b.text, |m| app.set_detail_blocks(m));
            }
        }
        let comments: Vec<CommentRow> = self
            .store
            .comments(item.id)
            .unwrap_or_default()
            .iter()
            .map(|c| CommentRow {
                author: c.author.as_str().into(),
                initial: initial(&c.author),
                you: c.author == ME,
                body: c.body.as_str().into(),
                when: dates::ago(c.created_at, now).into(),
            })
            .collect();
        publish(app.get_detail_comments(), comments, |_, _| true, |m| app.set_detail_comments(m));
        let mut history = self.store.item_activity(item.id).unwrap_or_default();
        history.reverse();
        let history: Vec<ActivityRow> = history.iter().map(|a| Self::activity_row(a, now)).collect();
        publish(app.get_detail_history(), history, |a, b| a.id == b.id, |m| app.set_detail_history(m));
        app.set_open_id(item.id as i32);
        app.set_detail_open(true);
    }

    /// Saves the title and description if they were changed in the panel.
    fn flush_detail(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let app = ui.global::<App>();
        let (id, loaded_title, loaded_description) = {
            let s = self.s.borrow();
            let Some(id) = s.detail else { return };
            (id, s.loaded_title.clone(), s.loaded_description.clone())
        };
        let title = app.get_detail_title().trim().to_string();
        let description = app.get_detail_description().to_string();
        let mut patch = ItemPatch::default();
        if title.is_empty() {
            // A title can't be emptied: put the old one back.
            app.set_detail_title(loaded_title.as_str().into());
        } else if title != loaded_title {
            patch.title = Some(title);
        }
        if description != loaded_description {
            patch.description = Some(description);
        }
        if patch.title.is_none() && patch.description.is_none() {
            return;
        }
        match self.store.update_item(id, patch, ME) {
            Ok(item) => {
                {
                    let mut s = self.s.borrow_mut();
                    s.loaded_title = item.title.clone();
                    s.loaded_description = item.description.clone();
                }
                app.set_detail_title(item.title.as_str().into());
                self.reload();
            }
            Err(e) => self.fail(e),
        }
    }

    fn send_comment(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let body = app.get_comment_draft().trim().to_string();
        let Some(id) = self.s.borrow().detail else { return };
        if body.is_empty() {
            return;
        }
        if self.change(self.store.add_comment(id, ME, &body)).is_some() {
            app.set_comment_draft("".into());
        }
    }

    fn toggle_check(&self, line: i32) {
        self.flush_detail();
        let Some(id) = self.s.borrow().detail else { return };
        let Ok(item) = self.store.item(id) else { return };
        // The line is one of the text on screen. An agent may just have written another.
        if item.description != self.s.borrow().loaded_description {
            self.reload();
            self.notice("The description had just changed, so nothing was ticked", 1);
            return;
        }
        let Some(description) = md::toggle(&item.description, line.max(0) as usize) else { return };
        self.change(self.store.update_item(
            id,
            ItemPatch { description: Some(description), description_was: Some(item.description), ..Default::default() },
            ME,
        ));
    }

    /// Puts back the description that an edit in the history replaced. The one there now is kept in
    /// the history in turn.
    fn put_back(&self, activity: Id) {
        self.flush_detail();
        let Some(id) = self.s.borrow().detail else { return };
        let text = match self.store.replaced_text(activity) {
            Ok(text) => text,
            Err(e) => return self.fail(e),
        };
        if self.change(self.store.update_item(id, ItemPatch { description: Some(text), ..Default::default() }, ME)).is_some() {
            self.notice("The earlier description is back", 0);
        }
    }

    // ─── The inbox ─────────────────────────────────────────────────────────

    fn approve(&self, id: Id) {
        self.flush_detail();
        let Some(approval) = self.change(self.store.approve(id, ME)) else { return };
        let key = approval.after.key.clone();
        self.s.borrow_mut().approval = Some(approval);
        self.answered(id);
        self.say(&format!("{key} approved"), 0, "Undo");
    }

    fn undo_approval(&self) {
        let Some(approval) = self.s.borrow_mut().approval.take() else { return };
        if let Some(item) = self.change(self.store.undo_approval(&approval, ME)) {
            self.notice(&format!("{} is waiting on you again", item.key), 0);
        }
    }

    /// In the inbox an item that has had its answer is finished with: its panel closes.
    fn answered(&self, id: Id) {
        if self.ui().global::<App>().get_page() == INBOX && self.s.borrow().detail == Some(id) {
            self.close_detail();
        }
    }

    fn ask_send_back(&self, id: Id) {
        self.flush_detail();
        let Some(one) = self.s.borrow().inbox.iter().find(|i| i.item.id == id).cloned() else { return };
        // A comment already being written on it is most likely the answer.
        let draft = if self.s.borrow().detail == Some(id) { self.ui().global::<App>().get_comment_draft().to_string() } else { String::new() };
        let key = &one.item.key;
        let (title, message, label, hint, action) = match one.ask {
            Ask::Review => (
                format!("Send {key} back"),
                "It leaves review to be worked on again, with your comment on it.",
                "Comment",
                "What needs to change?",
                "Send back",
            ),
            Ask::Decision => {
                (format!("Answer {key}"), "Your answer goes on it as a comment, and it stops waiting on you.", "Answer", "What should happen?", "Send answer")
            }
        };
        self.ask(Prompt::SendBack(id, one.ask), &title, message, Some((label, hint, &draft)), None, None, action, false);
    }

    // ─── New item ──────────────────────────────────────────────────────────

    fn new_item(&self, column: Id) {
        let ui = self.ui();
        let app = ui.global::<App>();
        {
            let mut s = self.s.borrow_mut();
            let Some(project) = s.project.as_ref().map(|p| p.id) else { return };
            let status_id = if s.status(column).is_some() { column } else { self.store.default_status(project).map(|st| st.id).unwrap_or(0) };
            // An item added while the board is filtered starts with what it's filtered to.
            s.draft = Fields {
                status_id,
                priority: if s.f_priorities.len() == 1 { Priority::from_i64(*s.f_priorities.first().unwrap_or(&0)) } else { Priority::None },
                kind: if s.f_kinds.len() == 1 { Kind::from_i64(*s.f_kinds.first().unwrap_or(&0)) } else { Kind::Task },
                module_id: s.f_module,
                labels: s.f_labels.iter().copied().collect(),
                due: None,
            };
        }
        app.set_composer_title("".into());
        app.set_composer_description("".into());
        self.show_draft();
        app.set_composer_open(true);
    }

    fn show_draft(&self) {
        let ui = self.ui();
        let s = self.s.borrow();
        let mut data = self.detail_data(&s, &s.draft, &dates::today());
        if let Some(d) = &s.draft.due {
            data.due = dates::due_label(d, &dates::today()).0.into();
        }
        ui.global::<App>().set_composer(data);
    }

    fn composer_submit(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let title = app.get_composer_title().trim().to_string();
        if title.is_empty() {
            return;
        }
        let new = {
            let s = self.s.borrow();
            let Some(project) = s.project.as_ref() else { return };
            let d = &s.draft;
            NewItem {
                project_id: project.id,
                title,
                description: app.get_composer_description().trim().to_string(),
                status_id: (d.status_id > 0).then_some(d.status_id),
                priority: Some(d.priority),
                kind: Some(d.kind),
                module_id: d.module_id,
                due: d.due.clone(),
                labels: d.labels.clone(),
            }
        };
        let Some(item) = self.change(self.store.create_item(new, ME)) else { return };
        app.set_composer_title("".into());
        app.set_composer_description("".into());
        if !app.get_composer_more() {
            app.set_composer_open(false);
        }
        self.notice(&format!("{} added", item.key), 0);
    }

    // ─── Dates ─────────────────────────────────────────────────────────────

    fn open_calendar(&self, target: Target, now: &Fields, x: f32, y: f32) {
        {
            let mut s = self.s.borrow_mut();
            s.cal_target = target;
            s.cal_month = dates::year_month(now.due.as_deref().unwrap_or(&dates::today()));
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_cal_current(now.due.as_deref().unwrap_or(&dates::today()).into());
        app.set_cal_keyed(ui.global::<Keyboard>().get_picking());
        app.set_cal_x(x);
        app.set_cal_y(y);
        self.show_calendar();
        app.set_cal_open(true);
    }

    fn show_calendar(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let (target, (year, month)) = {
            let s = self.s.borrow();
            (s.cal_target, s.cal_month)
        };
        let due = self.fields(target).and_then(|f| f.due);
        let today = dates::today();
        let (title, days) = dates::month_grid(year, month);
        app.set_cal_title(title.into());
        app.set_cal_has_date(due.is_some());
        app.set_cal_days(model(
            days.into_iter()
                .map(|(date, day, in_month)| CalDay {
                    today: date == today,
                    selected: due.as_deref() == Some(date.as_str()),
                    date: date.into(),
                    day: day as i32,
                    in_month,
                })
                .collect(),
        ));
    }

    /// Shows another month. The day the arrow keys are on goes with it.
    fn cal_shift(&self, step: i32) {
        let ui = self.ui();
        let keyed = ui.global::<App>().get_cal_keyed();
        self.cal_move(0, step);
        ui.global::<App>().set_cal_keyed(keyed);
    }

    /// Moves the day the arrow keys are on. The month shown follows it.
    fn cal_move(&self, days: i32, months: i32) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let mut date = dates::add_days(&app.get_cal_current(), days as i64);
        if months != 0 {
            let (year, month) = dates::year_month(&date);
            let (year, month) = dates::shift_month(year, month, months);
            let day: u32 = date.get(8..).and_then(|d| d.parse().ok()).unwrap_or(1);
            // The 31st goes to the last day of a shorter month.
            date = (1..=day).rev().map(|d| format!("{year:04}-{month:02}-{d:02}")).find(|d| dates::valid(d)).unwrap_or(date);
        }
        self.s.borrow_mut().cal_month = dates::year_month(&date);
        app.set_cal_current(date.into());
        app.set_cal_keyed(true);
        self.show_calendar();
    }

    fn cal_pick(&self, what: &str) {
        let today = dates::today();
        let due = match what {
            "" => None,
            "today" => Some(today),
            "tomorrow" => Some(dates::add_days(&today, 1)),
            "week" => Some(dates::add_days(&today, 7)),
            date if dates::valid(date) => Some(date.to_string()),
            _ => return,
        };
        let target = self.s.borrow().cal_target;
        self.ui().global::<App>().set_cal_open(false);
        self.set_field(target, |f| f.due = due);
    }

    // ─── Dialogs ───────────────────────────────────────────────────────────

    #[allow(clippy::too_many_arguments)]
    fn ask(
        &self,
        prompt: Prompt,
        title: &str,
        message: &str,
        first: Option<(&str, &str, &str)>,
        second: Option<(&str, &str, &str)>,
        colour: Option<usize>,
        action: &str,
        danger: bool,
    ) {
        self.close_menu();
        self.s.borrow_mut().prompt = prompt;
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_prompt_title(title.into());
        app.set_prompt_message(message.into());
        let (label, hint, text) = first.unwrap_or_default();
        app.set_prompt_label1(label.into());
        app.set_prompt_hint1(hint.into());
        app.set_prompt_text1(text.into());
        app.set_prompt_long(matches!(prompt, Prompt::SendBack(..)));
        app.set_prompt_two(second.is_some());
        let (label, hint, text) = second.unwrap_or_default();
        app.set_prompt_label2(label.into());
        app.set_prompt_hint2(hint.into());
        app.set_prompt_text2(text.into());
        app.set_prompt_colours(colour.is_some());
        app.set_prompt_colour(colour.unwrap_or(0) as i32);
        app.set_prompt_action(action.into());
        app.set_prompt_danger(danger);
        app.set_prompt_error("".into());
        app.set_prompt_open(true);
    }

    fn close_prompt(&self) {
        self.s.borrow_mut().prompt = Prompt::None;
        self.ui().global::<App>().set_prompt_open(false);
    }

    fn colour_index(hex: &str) -> usize {
        COLOURS.iter().position(|(_, h)| h.eq_ignore_ascii_case(hex)).unwrap_or(0)
    }

    /// A colour no other project has yet, so a new one is told apart at a glance.
    fn spare_colour(&self) -> usize {
        let s = self.s.borrow();
        (0..COLOURS.len()).find(|i| !s.projects.iter().any(|p| p.colour.eq_ignore_ascii_case(COLOURS[*i].1))).unwrap_or(0)
    }

    fn ask_new_project(&self) {
        let colour = self.spare_colour();
        self.ask(
            Prompt::NewProject,
            "New project",
            "Its own board, labels, modules and colour.",
            Some(("Name", "Website relaunch", "")),
            None,
            Some(colour),
            "Create project",
            false,
        );
    }

    /// Asks for a picture file and makes it the project's icon.
    fn ask_icon(&self, id: Id) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.shell.pick_picture(
            ui.window(),
            Box::new(move |path| {
                let Some(path) = path else { return };
                // The dialog answers on its own thread; the change is made on the interface's.
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ctrl) = CTRL.with(|c| c.borrow().clone()) {
                        ctrl.set_icon(id, &path);
                    }
                });
            }),
        );
    }

    fn set_icon(&self, id: Id, path: &std::path::Path) {
        let read = std::fs::metadata(path).and_then(|m| {
            if m.len() > lane_core::icon::MAX_FILE {
                return Err(std::io::Error::other("it is too large for an icon"));
            }
            std::fs::read(path)
        });
        match read {
            Ok(bytes) => {
                self.change_icon(id, Some(&bytes));
            }
            Err(e) => self.fail(format!("That file couldn't be read: {e}")),
        }
    }

    fn ask_edit_project(&self, id: Id) {
        let Ok(p) = self.store.project(id) else { return };
        self.ask(
            Prompt::EditProject(id),
            "Project",
            "",
            Some(("Name", "", &p.name)),
            Some(("Key", "The start of its items' keys, such as WEB", &p.key)),
            Some(Self::colour_index(&p.colour)),
            "Save",
            false,
        );
    }

    fn ask_describe_project(&self, id: Id) {
        let Ok(p) = self.store.project(id) else { return };
        self.ask(
            Prompt::DescribeProject(id),
            "Description",
            "A line about the project, shown on its overview.",
            Some(("Description", "What this project is for", &p.description)),
            None,
            None,
            "Save",
            false,
        );
    }

    fn ask_delete_project(&self, id: Id) {
        let Ok(p) = self.store.project(id) else { return };
        let count = self.store.items(id, false).map_or(0, |i| i.len()) + self.store.items(id, true).map_or(0, |i| i.len());
        let what = match count {
            0 => "It has no items.".to_string(),
            1 => "Its one item goes with it.".to_string(),
            n => format!("Its {n} items go with it."),
        };
        self.ask(Prompt::DeleteProject(id), &format!("Delete {}?", p.name), &format!("{what} This can't be undone."), None, None, None, "Delete project", true);
    }

    fn ask_new_label(&self, then: Option<Target>) {
        let used = self.s.borrow().labels.len();
        self.ask(Prompt::NewLabel(then), "New label", "", Some(("Name", "Design", "")), None, Some((used + 1) % COLOURS.len()), "Add label", false);
    }

    fn ask_edit_label(&self, id: Id) {
        let Some(label) = self.s.borrow().labels.iter().find(|l| l.id == id).cloned() else { return };
        self.ask(Prompt::EditLabel(id), "Label", "", Some(("Name", "", &label.name)), None, Some(Self::colour_index(&label.colour)), "Save", false);
    }

    fn ask_delete_label(&self, id: Id) {
        let Some(label) = self.s.borrow().labels.iter().find(|l| l.id == id).cloned() else { return };
        self.ask(
            Prompt::DeleteLabel(id),
            &format!("Delete the label {}?", label.name),
            "It comes off every item that has it. The items stay.",
            None,
            None,
            None,
            "Delete label",
            true,
        );
    }

    fn ask_new_module(&self, then: Option<Target>) {
        self.ask(
            Prompt::NewModule(then),
            "New module",
            "A slice of the project: a milestone, a release or an area.",
            Some(("Name", "MVP", "")),
            None,
            None,
            "Add module",
            false,
        );
    }

    fn ask_rename_module(&self, id: Id) {
        let name = self.s.borrow().module_name(Some(id));
        self.ask(Prompt::RenameModule(id), "Rename module", "", Some(("Name", "", &name)), None, None, "Save", false);
    }

    fn ask_delete_module(&self, id: Id) {
        let name = self.s.borrow().module_name(Some(id));
        self.ask(Prompt::DeleteModule(id), &format!("Delete the module {name}?"), "Its items stay, without a module.", None, None, None, "Delete module", true);
    }

    fn ask_new_column(&self) {
        self.ask(
            Prompt::NewColumn,
            "New column",
            "It goes at the end. Its menu moves it and says what being in it means.",
            Some(("Name", "Blocked", "")),
            None,
            None,
            "Add column",
            false,
        );
    }

    fn ask_rename_column(&self, id: Id) {
        let name = self.s.borrow().status(id).map(|s| s.name.clone()).unwrap_or_default();
        self.ask(Prompt::RenameColumn(id), "Rename column", "", Some(("Name", "", &name)), None, None, "Save", false);
    }

    fn ask_delete_column(&self, id: Id) {
        let (name, count, heir) = {
            let s = self.s.borrow();
            let Some(at) = s.statuses.iter().position(|st| st.id == id) else { return };
            let heir = if at > 0 { s.statuses.get(at - 1) } else { s.statuses.get(1) };
            (
                s.statuses[at].name.clone(),
                self.store.item_counts(s.statuses[at].project_id).ok().and_then(|all| all.into_iter().find(|(column, _)| *column == id)).map_or(0, |(_, n)| n),
                heir.map(|h| h.name.clone()).unwrap_or_default(),
            )
        };
        let message = match count {
            0 => "It has no items.".to_string(),
            1 => format!("Its one item moves to {heir}."),
            n => format!("Its {n} items move to {heir}."),
        };
        self.ask(Prompt::DeleteColumn(id), &format!("Delete the column {name}?"), &message, None, None, None, "Delete column", true);
    }

    fn ask_delete_item(&self, id: Id) {
        let Ok(item) = self.store.item(id) else { return };
        self.ask(
            Prompt::DeleteItem(id),
            &format!("Delete {}?", item.key),
            &format!("\"{}\" goes for good, with its comments. Archive it instead to keep it out of the way.", item.title),
            None,
            None,
            None,
            "Delete",
            true,
        );
    }

    fn prompt_submit(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let prompt = self.s.borrow().prompt;
        let first = app.get_prompt_text1().trim().to_string();
        let second = app.get_prompt_text2().trim().to_string();
        let colour = COLOURS[(app.get_prompt_colour().max(0) as usize).min(COLOURS.len() - 1)].1;
        let project = self.s.borrow().project.as_ref().map(|p| p.id);
        let needs_name = !matches!(
            prompt,
            Prompt::DeleteProject(_)
                | Prompt::DeleteLabel(_)
                | Prompt::DeleteModule(_)
                | Prompt::DeleteColumn(_)
                | Prompt::DeleteItem(_)
                | Prompt::DescribeProject(_)
                | Prompt::SendBack(..)
                | Prompt::Restore
                | Prompt::Settle(_)
                | Prompt::SyncOff
                | Prompt::None
        );
        if needs_name && first.is_empty() {
            app.set_prompt_error("Give it a name.".into());
            return;
        }
        let mut then: Option<(Target, &str, Id)> = None;
        let mut said: Option<String> = None;
        let result: lane_core::Result<()> = (|| {
            match prompt {
                Prompt::None => {}
                Prompt::NewProject => {
                    let p = self.store.create_project(&first, None, Some(colour))?;
                    self.flush_detail();
                    let mut s = self.s.borrow_mut();
                    s.project = Some(p.clone());
                    s.detail = None;
                    s.f_labels.clear();
                    s.f_module = None;
                    s.f_priorities.clear();
                    s.f_kinds.clear();
                    s.archive = false;
                    drop(s);
                    self.save("current_project", &p.id.to_string());
                    app.set_page(BOARD);
                }
                Prompt::EditProject(id) => {
                    self.store.update_project(id, Some(&first), (!second.is_empty()).then_some(second.as_str()), None, Some(colour))?;
                }
                Prompt::DescribeProject(id) => {
                    self.store.update_project(id, None, None, Some(&first), None)?;
                }
                Prompt::DeleteProject(id) => {
                    self.store.delete_project(id)?;
                    said = Some("Project deleted".into());
                }
                Prompt::NewLabel(target) => {
                    let Some(project) = project else { return Ok(()) };
                    let label = self.store.create_label(project, &first, Some(colour))?;
                    then = target.map(|t| (t, "label", label.id));
                }
                Prompt::EditLabel(id) => self.store.update_label(id, Some(&first), Some(colour))?,
                Prompt::DeleteLabel(id) => self.store.delete_label(id)?,
                Prompt::NewModule(target) => {
                    let Some(project) = project else { return Ok(()) };
                    let module = self.store.create_module(project, &first)?;
                    then = target.map(|t| (t, "module", module.id));
                }
                Prompt::RenameModule(id) => self.store.rename_module(id, &first)?,
                Prompt::DeleteModule(id) => self.store.delete_module(id)?,
                Prompt::NewColumn => {
                    let Some(project) = project else { return Ok(()) };
                    self.store.create_status(project, &first, StatusKind::Todo)?;
                }
                Prompt::RenameColumn(id) => {
                    self.store.update_status(id, Some(&first), None)?;
                }
                Prompt::DeleteColumn(id) => self.store.delete_status(id)?,
                Prompt::DeleteItem(id) => {
                    let key = self.store.item(id).map(|i| i.key).unwrap_or_default();
                    self.store.delete_item(id, ME)?;
                    said = Some(format!("{key} deleted"));
                }
                Prompt::SendBack(id, ask) => {
                    let item = self.store.send_back(id, ask, &first, ME)?;
                    if self.s.borrow().detail == Some(id) {
                        app.set_comment_draft("".into());
                    }
                    self.answered(id);
                    said = Some(format!("{} answered, with your comment on it", item.key));
                }
                Prompt::Restore => {
                    let Some(copy) = self.s.borrow().restoring.clone() else { return Ok(()) };
                    if !copy.is_there() {
                        self.show_backups();
                        return Err(lane_core::Error::Invalid("that copy is gone, so nothing was restored".into()));
                    }
                    self.flush_detail();
                    self.store.restore(&copy.path)?;
                    // Whatever was open may not be there now, or may be something else.
                    let mut s = self.s.borrow_mut();
                    s.detail = None;
                    s.approval = None;
                    drop(s);
                    self.show_backups();
                    said = Some("Backup restored".into());
                }
                Prompt::Connect(join) => {
                    let computer = Computer::new(&first, join)?;
                    self.flush_detail();
                    computer.save(&self.data_dir)?;
                    if let Err(why) = self.shell.keep_syncing(true) {
                        Computer::remove(&self.data_dir);
                        return Err(lane_core::Error::Invalid(why));
                    }
                }
                Prompt::Settle(answer) => {
                    self.flush_detail();
                    match Computer::read(&self.data_dir) {
                        // The computer that connects does it, on whichever of the two this is said.
                        Some(computer) => {
                            let join = Some(if answer == Restored::Keep { Join::Give } else { Join::Take });
                            Computer { join, ..computer }.save(&self.data_dir)?;
                        }
                        None => self.store.sync_settle(answer)?,
                    }
                }
                Prompt::SyncOff => {
                    let stopped = self.shell.keep_syncing(false);
                    Computer::remove(&self.data_dir);
                    self.store.sync_off()?;
                    stopped.map_err(lane_core::Error::Invalid)?;
                    said = Some("Sync is off".into());
                }
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.close_prompt();
                // What was agreed to may have replaced the whole board, pictures too.
                self.s.borrow_mut().seen = -1;
                self.reload();
                self.show_sync();
                // A label or module made from a chooser goes straight onto what was being chosen for.
                if let Some((target, field, id)) = then {
                    self.set_field(target, |f| {
                        if field == "label" {
                            if !f.labels.contains(&id) {
                                f.labels.push(id);
                            }
                        } else {
                            f.module_id = Some(id);
                        }
                    });
                }
                if let Some(text) = said {
                    self.notice(&text, 0);
                }
            }
            Err(e) => {
                let mut text = e.to_string();
                if let Some(first) = text.get(..1) {
                    text = first.to_uppercase() + &text[1..];
                }
                if !text.ends_with('.') {
                    text.push('.');
                }
                app.set_prompt_error(text.into());
            }
        }
    }

    // ─── Search and commands ───────────────────────────────────────────────

    fn open_palette(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        self.close_menu();
        app.set_palette_query("".into());
        self.fill_palette("");
        app.set_palette_open(true);
    }

    fn fill_palette(&self, query: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let icons = ui.global::<Icons>();
        let q = query.trim().to_lowercase();
        let s = self.s.borrow();
        let mut rows: Vec<PaletteRow> = Vec::new();
        let mut actions: Vec<Action> = Vec::new();

        if !q.is_empty() {
            for item in self.store.search(query.trim(), 30).unwrap_or_default() {
                let here = s.project.as_ref().is_some_and(|p| p.id == item.project_id);
                let status = if here { s.status(item.status_id).cloned() } else { self.store.status(item.status_id).ok() };
                let place = if here {
                    status.as_ref().map(|st| st.name.clone()).unwrap_or_default()
                } else {
                    s.projects.iter().find(|p| p.id == item.project_id).map(|p| p.name.clone()).unwrap_or_default()
                };
                rows.push(PaletteRow {
                    id: "item".into(),
                    value: item.id as i32,
                    kind: 1,
                    state: status.map_or(1, |st| st.kind.as_i64() as i32),
                    key: item.key.as_str().into(),
                    title: item.title.as_str().into(),
                    hint: if item.archived { format!("{place}, archived").into() } else { place.into() },
                    ..Default::default()
                });
                actions.push(Action::Item(item.id));
            }
        }

        let command = |title: &str, hint: &str, icon: SharedString, action: Action, rows: &mut Vec<PaletteRow>, actions: &mut Vec<Action>| {
            if q.is_empty() || title.to_lowercase().contains(&q) {
                rows.push(PaletteRow { id: "command".into(), kind: 0, icon, title: title.into(), hint: hint.into(), ..Default::default() });
                actions.push(action);
            }
        };
        if s.project.is_some() {
            command("New item", "C", icons.get_plus(), Action::NewItem, &mut rows, &mut actions);
            command("Go to the inbox", "G I", icons.get_inbox(), Action::Page(INBOX), &mut rows, &mut actions);
            command("Go to the board", "G B", icons.get_board(), Action::Page(1), &mut rows, &mut actions);
            command("Go to the list", "G L", icons.get_list(), Action::Page(2), &mut rows, &mut actions);
            command("Go to the overview", "G O", icons.get_overview(), Action::Page(0), &mut rows, &mut actions);
            command(if s.archive { "Leave the archive" } else { "Show archived items" }, "", icons.get_archive(), Action::Archive, &mut rows, &mut actions);
        }
        command("New project", "", icons.get_folder(), Action::NewProject, &mut rows, &mut actions);
        command("Settings", "Ctrl ,", icons.get_settings(), Action::Page(3), &mut rows, &mut actions);
        command("Show or hide the sidebar", "Ctrl B", icons.get_sidebar(), Action::Sidebar, &mut rows, &mut actions);
        command(
            if cfg!(windows) { "Theme: follow Windows" } else { "Theme: follow the system" },
            "",
            icons.get_sun(),
            Action::Theme(0),
            &mut rows,
            &mut actions,
        );
        command("Theme: dark", "", icons.get_sun(), Action::Theme(1), &mut rows, &mut actions);
        command("Theme: light", "", icons.get_sun(), Action::Theme(2), &mut rows, &mut actions);

        let dark = self.dark(s.theme_mode);
        for (i, p) in s.projects.iter().enumerate() {
            if s.project.as_ref().is_some_and(|c| c.id == p.id) {
                continue;
            }
            if q.is_empty() || p.name.to_lowercase().contains(&q) || p.key.to_lowercase().contains(&q) {
                let tile = self.tile(dark, p);
                rows.push(PaletteRow {
                    id: "project".into(),
                    value: p.id as i32,
                    kind: 2,
                    colour: tile.colour,
                    letters: tile.letters,
                    ink: tile.ink,
                    picture: tile.picture,
                    has_picture: tile.has_picture,
                    title: format!("Switch to {}", p.name).into(),
                    hint: if i < 9 { format!("Ctrl {}", i + 1).into() } else { "".into() },
                    ..Default::default()
                });
                actions.push(Action::Project(p.id));
            }
        }
        drop(s);
        self.s.borrow_mut().palette = actions;
        app.set_palette_rows(model(rows));
        app.set_palette_current(0);
    }

    fn palette_run(&self, index: i32) {
        let action = self.s.borrow().palette.get(index.max(0) as usize).copied();
        let Some(action) = action else { return };
        self.ui().global::<App>().set_palette_open(false);
        match action {
            Action::Item(id) => self.open_item(id),
            Action::Project(id) => self.switch_project(id),
            Action::Page(page) => self.navigate(page),
            Action::NewItem => self.new_item(-1),
            Action::NewProject => self.ask_new_project(),
            Action::Sidebar => self.toggle_sidebar(),
            Action::Archive => self.toggle_archive(),
            Action::Theme(mode) => self.set_theme(mode),
        }
    }

    // ─── Settings ──────────────────────────────────────────────────────────

    /// Lists the copies of the board, while Settings is showing.
    fn show_backups(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_page() != SETTINGS {
            return;
        }
        let all = self.store.backups();
        let rows = all
            .iter()
            .map(|b| BackupRow {
                title: dates::day_and_time(b.made_at).into(),
                note: format!("{}{}", what_it_holds(b), if b.before_restore { ", before it was replaced" } else { "" }).into(),
            })
            .collect();
        publish(app.get_backups(), rows, |a, b| a.title == b.title, |m| app.set_backups(m));
        self.s.borrow_mut().backups = all;
    }

    fn ask_restore(&self, at: usize) {
        let Some(copy) = self.s.borrow().backups.get(at).cloned() else { return };
        self.s.borrow_mut().restoring = Some(copy.clone());
        self.ask(
            Prompt::Restore,
            "Restore this backup?",
            &format!(
                "Every project goes back to how it was then ({}): {}. What's on the board now is backed up first, so you can return to it.{}",
                dates::day_and_time(copy.made_at),
                what_it_holds(&copy),
                if self.store.sync_state().ok().flatten().is_some() { " Sync then waits until you choose which board both computers get." } else { "" }
            ),
            None,
            None,
            None,
            "Restore",
            true,
        );
    }

    /// Shows how sync is going, and says so once when it needs the user.
    fn show_sync(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let computer = Computer::read(&self.data_dir);
        let state = self.store.sync_state();
        let on = computer.is_some() || !matches!(state, Ok(None));
        let view = if on { sync_view(computer.as_ref(), state, SyncStatus::read(&self.data_dir), lane_core_now()) } else { SyncView::default() };
        let tell = view.ask && !std::mem::replace(&mut self.s.borrow_mut().sync_told, view.ask);
        app.set_sync_offered(self.shell.can_connect());
        app.set_sync_own_projects(!self.s.borrow().projects.is_empty());
        app.set_sync_on(on);
        app.set_sync_kind(view.kind);
        app.set_sync_ask(view.ask);
        app.set_sync_title(view.title.into());
        app.set_sync_note(view.note.into());
        if tell {
            self.notice("Sync is waiting for you: see Settings", 1);
        }
    }

    fn ask_sync(&self, what: &str) {
        let computer = Some(("The other computer, as ssh knows it", "me@my-pc", ""));
        let own = !self.s.borrow().projects.is_empty();
        let kept = "It is backed up first.";
        match what {
            "take" => {
                let message = format!(
                    "This computer gets the other one's board.{}",
                    if own { format!(" The board here now is replaced. {kept}") } else { String::new() }
                );
                self.ask(Prompt::Connect(Join::Take), "Connect to another computer", &message, computer, None, None, "Connect", own);
            }
            "add" => self.ask(
                Prompt::Connect(Join::Add),
                "Combine two boards",
                "Both computers get every project of both. Where two projects have the same key, the newer one gets another.",
                computer,
                None,
                None,
                "Combine",
                false,
            ),
            "keep" => self.ask(
                Prompt::Settle(Restored::Keep),
                "Use this board on both computers?",
                &format!("The other computer's board is replaced with this one. {kept}"),
                None,
                None,
                None,
                "Use this board",
                true,
            ),
            "discard" => self.ask(
                Prompt::Settle(Restored::Discard),
                "Use the other computer's board?",
                &format!("The board on this computer is replaced with the other one's. {kept}"),
                None,
                None,
                None,
                "Use the other board",
                true,
            ),
            _ => self.ask(
                Prompt::SyncOff,
                "Turn off sync?",
                "Both computers keep their board as it is, and changes no longer reach the other one.",
                None,
                None,
                None,
                "Turn off",
                false,
            ),
        }
    }

    fn copy(self: &Rc<Self>, what: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let (text, said) = match what {
            "command" => (app.get_mcp_command(), "Command copied"),
            "json" => (app.get_mcp_json(), "Settings copied"),
            "path" => (app.get_data_path(), "Path copied"),
            _ => return,
        };
        if self.shell.copy_text(text.as_str()) {
            self.notice(said, 0);
        } else {
            self.fail("Couldn't reach the clipboard");
        }
    }
}

#[derive(Default)]
struct SyncView {
    title: String,
    note: String,
    /// 0 fine, 1 waiting, 2 needs the user.
    kind: i32,
    ask: bool,
}

/// What went wrong, written like the rest: errors start small and have no full stop.
fn sentence(why: &str) -> String {
    let mut rest = why.trim().trim_end_matches('.').chars();
    rest.next().map_or(String::new(), |first| format!("{}{}.", first.to_uppercase(), rest.as_str()))
}

/// What Settings says about sync. `computer` is there on the one that connects.
fn sync_view(computer: Option<&Computer>, state: lane_core::Result<Option<SyncState>>, status: Option<SyncStatus>, now: i64) -> SyncView {
    let state = match state {
        Ok(state) => state,
        Err(e) => return SyncView { title: "Sync isn't working".into(), note: e.to_string(), kind: 2, ask: false },
    };
    let name = computer.map(|c| c.computer.clone()).or(state.as_ref().and_then(|s| s.with.clone())).unwrap_or_else(|| "the other computer".into());
    let last = status.as_ref().and_then(|s| s.synced_at);
    let since = last.map(|at| format!("Last in step: {}. ", dates::day_and_time(at))).unwrap_or_default();
    let kept = "Changes are sent when it can be reached.";
    let answered = computer.is_some_and(|c| c.join.is_some()) || state.as_ref().is_some_and(|s| matches!(s.restored, Restored::Keep | Restored::Discard));
    let restored = state.as_ref().is_some_and(|s| s.restored == Restored::Ask);
    let how = status.as_ref().map(|s| s.how);
    let why = sentence(&status.map(|s| s.why).unwrap_or_default());
    if !answered && (restored || how == Some(How::Ask)) {
        let why = if why.is_empty() { "The board on this computer was restored from a backup.".into() } else { why };
        return SyncView {
            title: "Which board should both computers have?".into(),
            note: format!("{why} Nothing is sent until you choose."),
            kind: 2,
            ask: true,
        };
    }
    match how {
        Some(How::Failed) => SyncView { title: "Sync isn't working".into(), note: why, kind: 2, ask: false },
        Some(How::Away) => SyncView { title: format!("Can't reach {name}"), note: format!("{why} {since}{kept}").trim_start().into(), kind: 1, ask: false },
        // It is noted every half a minute while they are connected.
        Some(_) if !answered && last.is_some_and(|at| now - at < 90) => {
            SyncView { title: format!("In step with {name}"), note: "Changes show on the other computer within a few seconds.".into(), kind: 0, ask: false }
        }
        Some(_) if !answered => SyncView { title: format!("Waiting for {name}"), note: format!("{since}{kept}"), kind: 1, ask: false },
        _ => SyncView { title: format!("Connecting to {name}"), note: String::new(), kind: 1, ask: false },
    }
}

/// "3 projects, 41 items"
fn what_it_holds(copy: &Backup) -> String {
    let count = |n: i64, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    format!("{}, {}", count(copy.projects, "project"), count(copy.items, "item"))
}

fn lane_core_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chip(text: &str) -> Chip {
        Chip { text: text.into(), colour: Default::default() }
    }

    #[test]
    fn a_column_is_the_same_only_while_its_cards_and_their_labels_are() {
        let card = |title: &str, label: &str| (CardData { title: title.into(), ..Default::default() }, vec![chip(label)]);
        let column = |cards| Column { id: 1, name: "To Do".into(), kind: 1, cards };
        assert!(column(vec![card("A", "Bug")]) == column(vec![card("A", "Bug")]));
        assert!(column(vec![card("A", "Bug")]) != column(vec![card("B", "Bug")]));
        assert!(column(vec![card("A", "Bug")]) != column(vec![card("A", "Idea")]));
        assert!(column(vec![card("A", "Bug")]) != column(vec![card("A", "Bug"), card("B", "Bug")]));
        // What the interface is given has the labels back on the card.
        assert_eq!(card_data(&card("A", "Bug")).labels.row_data(0).unwrap().text, "Bug");
    }

    #[test]
    fn a_list_becomes_the_new_one_whatever_changed() {
        let lists: [&[i32]; 9] = [&[], &[1], &[1, 2, 3, 4], &[2, 1, 3, 4], &[1, 3, 4], &[4, 1, 2, 3], &[1, 2, 9, 3, 4], &[5, 6], &[1, 1, 1, 2]];
        for was in lists {
            for now in lists {
                let shown = VecModel::from(was.to_vec());
                revise(&shown, was, now, |a, b| a == b, |n| *n);
                assert_eq!(shown.iter().collect::<Vec<_>>(), now, "{was:?} to {now:?}");
            }
        }
        // And over a long list, where it is replaced whole.
        let (short, long) = (vec![0; 3], (0..100).collect::<Vec<i32>>());
        let shown = VecModel::from(short.clone());
        revise(&shown, &short, &long, |a, b| a == b, |n| *n);
        assert_eq!(shown.iter().collect::<Vec<_>>(), long);
    }

    #[test]
    fn only_the_rows_that_changed_are_made_again() {
        let was: Vec<i32> = (0..50).collect();
        let mut now = was.clone();
        now[20] = 99;
        now.insert(30, 98);
        let shown = VecModel::from(was.clone());
        let made = Cell::new(0);
        revise(
            &shown,
            &was,
            &now,
            |a, b| a == b,
            |n| {
                made.set(made.get() + 1);
                *n
            },
        );
        assert_eq!(shown.iter().collect::<Vec<_>>(), now);
        assert!(made.get() <= 12, "{} rows were made again", made.get());
    }

    #[test]
    fn a_row_is_never_changed_into_another_thing() {
        use Step::*;
        let plan = |was: &[(i32, &str)], now: &[(i32, &str)]| steps(was, now, |a, b| a.0 == b.0).unwrap();
        // One comes in above another whose text changed at the same time.
        assert_eq!(plan(&[(1, "now")], &[(2, "now"), (1, "1 min ago")]), [Add(0), Change(1)]);
        assert_eq!(plan(&[(1, "a")], &[(2, "a")]), [Remove, Add(0)]);
        // One row moving leaves the rest where they are, whichever way it goes.
        assert_eq!(plan(&[(1, ""), (2, ""), (3, "")], &[(2, ""), (3, ""), (1, "")]), [Remove, Keep, Keep, Add(2)]);
        assert_eq!(plan(&[(1, ""), (2, ""), (3, "")], &[(3, ""), (1, ""), (2, "")]), [Add(0), Keep, Keep, Remove]);
        let (was, now): (Vec<_>, Vec<_>) = ((0..40).map(|n| (n, "")).collect(), (50..90).map(|n| (n, "")).collect());
        assert_eq!(steps(&was, &now, |a, b| a.0 == b.0), None);
    }

    #[test]
    fn settings_say_how_sync_is_going() {
        let pc = Computer { computer: "me@pc".into(), command: None, join: None };
        let status = |how, at| Some(SyncStatus { how, synced_at: at, why: String::new() });
        let view = |c, s| sync_view(Some(c), Ok(None), s, 1000);
        assert_eq!(view(&pc, None).title, "Connecting to me@pc");
        assert_eq!(view(&pc, status(How::Synced, Some(990))).title, "In step with me@pc");
        // The program that keeps it so has stopped, or the computer slept.
        assert_eq!(view(&pc, status(How::Synced, Some(100))).title, "Waiting for me@pc");
        assert_eq!(view(&pc, status(How::Away, None)).title, "Can't reach me@pc");
        assert!(view(&pc, status(How::Ask, None)).ask);
        assert_eq!(sentence("no route to host"), "No route to host.");
        // Answered, and about to be done.
        assert!(!view(&Computer { join: Some(Join::Give), ..pc.clone() }, status(How::Ask, None)).ask);
    }

    #[test]
    fn a_shown_list_is_changed_in_place() {
        let shown = model(vec![chip("Bug"), chip("Idea")]);
        for rows in [vec![chip("Bug"), chip("Design")], vec![chip("Design")], vec![], vec![chip("Bug")]] {
            publish(shown.clone(), rows.clone(), |a, b| a == b, |_| panic!("the list itself was replaced"));
            assert_eq!(shown.iter().collect::<Vec<_>>(), rows);
        }
        // Before the first rows there is nothing to change.
        let mut first = false;
        publish(ModelRc::default(), vec![chip("Bug")], |a, b| a == b, |_| first = true);
        assert!(first);
    }
}
