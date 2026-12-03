//! The menu bar in AppKit, built from the model in `mod.rs`.
//!
//! One target object serves every Bloom item: its action queues the
//! item's command (by tag), `validateMenuItem:` enables, ticks and
//! retitles items from the published state as a menu opens, and as each
//! menu's delegate it fills Open Recent and answers key presses. To a key
//! press it claims only the AppKit items' own shortcuts (Hide, Minimize,
//! Full Screen…); every other press goes on to the window, where the
//! keymap runs it, so a shortcut shown in a menu never runs twice and
//! text fields keep their keys.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventModifierFlags,
    NSMenu, NSMenuDelegate, NSMenuItem,
};
use objc2_foundation::NSString;

use super::{Action, Item, Menu, Mods, Native, Role, Shortcut, RECENT_TITLE};
use crate::keys::{Command, Keymap, ALL};

/// Tags at and above this are Open Recent's projects (by index); below,
/// a command's index in `ALL` plus one.
const RECENT: isize = 1 << 20;

thread_local! {
    static TARGET: RefCell<Option<Retained<Target>>> = const { RefCell::new(None) };
    /// The projects Open Recent showed when it last opened.
    static SHOWN: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    /// Each Bloom item's title in the model, by tag (validation retitles from it).
    static TITLES: RefCell<HashMap<isize, &'static str>> = RefCell::new(HashMap::new());
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and Target has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BloomMenuTarget"]
    struct Target;

    impl Target {
        #[unsafe(method(runMenuItem:))]
        fn run_menu_item(&self, item: &NSMenuItem) {
            picked(item.tag());
        }

        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, item: &NSMenuItem) -> bool {
            validate(item)
        }

        // NSMenuDelegate's key-equivalent hook (objc2 leaves it out, for its
        // out-parameters). Implementing it means AppKit asks here instead of
        // matching the menus' shortcuts itself.
        #[unsafe(method(menuHasKeyEquivalent:forEvent:target:action:))]
        fn menu_has_key_equivalent(&self, _menu: &NSMenu, event: &NSEvent, target: *mut *mut AnyObject, action: *mut *const c_void) -> bool {
            native_key(event, target, action)
        }
    }

    unsafe impl NSObjectProtocol for Target {}

    unsafe impl NSMenuDelegate for Target {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            if menu.title().to_string() == RECENT_TITLE {
                fill_recent(self, menu);
            }
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn tag(c: Command) -> isize {
    ALL.iter()
        .position(|x| *x == c)
        .map_or(0, |i| i as isize + 1)
}

fn command(tag: isize) -> Option<Command> {
    usize::try_from(tag - 1)
        .ok()
        .and_then(|i| ALL.get(i))
        .copied()
}

fn native_selector(n: Native) -> Sel {
    match n {
        Native::Hide => sel!(hide:),
        Native::HideOthers => sel!(hideOtherApplications:),
        Native::ShowAll => sel!(unhideAllApplications:),
        Native::Minimize => sel!(performMiniaturize:),
        Native::Zoom => sel!(performZoom:),
        Native::BringAllToFront => sel!(arrangeInFront:),
        Native::FullScreen => sel!(toggleFullScreen:),
    }
}

/// Sent to the application (else to the key window).
fn native_to_app(n: Native) -> bool {
    matches!(
        n,
        Native::Hide | Native::HideOthers | Native::ShowAll | Native::BringAllToFront
    )
}

fn mask(m: Mods) -> NSEventModifierFlags {
    let mut f = NSEventModifierFlags::empty();
    for (on, flag) in [
        (m.cmd, NSEventModifierFlags::Command),
        (m.shift, NSEventModifierFlags::Shift),
        (m.alt, NSEventModifierFlags::Option),
        (m.ctrl, NSEventModifierFlags::Control),
    ] {
        if on {
            f |= flag;
        }
    }
    f
}

fn new_item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<Sel>,
    key: Option<&Shortcut>,
) -> Retained<NSMenuItem> {
    let equivalent = key.map_or("", |k| k.key.as_str());
    // SAFETY: the action is one the item's target (or the responder chain) implements.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &ns(title),
            action,
            &ns(equivalent),
        )
    };
    if let Some(k) = key {
        // Set even when empty: AppKit otherwise assumes ⌘.
        item.setKeyEquivalentModifierMask(mask(k.mods));
    }
    item
}

/// An item running `c` through `target`.
fn command_item(
    mtm: MainThreadMarker,
    target: &Target,
    c: Command,
    title: &'static str,
    keys: &Keymap,
) -> Retained<NSMenuItem> {
    let item = new_item(
        mtm,
        title,
        Some(sel!(runMenuItem:)),
        super::shortcut_for(keys, c).as_ref(),
    );
    let t: &AnyObject = target;
    // SAFETY: Target implements runMenuItem:, and the target outlives the menus (it is kept in TARGET).
    unsafe { item.setTarget(Some(t)) };
    item.setTag(tag(c));
    TITLES.with(|m| m.borrow_mut().insert(tag(c), title));
    item
}

fn new_menu(mtm: MainThreadMarker, target: &Target, title: &str) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns(title));
    menu.setDelegate(Some(ProtocolObject::from_ref(target)));
    menu
}

fn build(
    mtm: MainThreadMarker,
    target: &Target,
    app: &NSApplication,
    title: &str,
    items: &[Item],
    keys: &Keymap,
) -> Retained<NSMenu> {
    let menu = new_menu(mtm, target, title);
    for i in items {
        let item = match i {
            Item::Separator => NSMenuItem::separatorItem(mtm),
            Item::Run(c, t) => command_item(mtm, target, *c, t, keys),
            // No target: the responder chain (the window, then the application) answers.
            Item::Native(n, t) => {
                new_item(mtm, t, Some(native_selector(*n)), n.shortcut().as_ref())
            }
            Item::Sub(t, sub) => {
                let item = new_item(mtm, t, None, None);
                item.setSubmenu(Some(&build(mtm, target, app, t, sub, keys)));
                item
            }
            Item::Recent => {
                let item = new_item(mtm, RECENT_TITLE, None, None);
                item.setSubmenu(Some(&new_menu(mtm, target, RECENT_TITLE)));
                item
            }
            Item::Services => {
                let item = new_item(mtm, "Services", None, None);
                let services = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns("Services"));
                item.setSubmenu(Some(&services));
                app.setServicesMenu(Some(&services));
                item
            }
        };
        menu.addItem(&item);
    }
    menu
}

/// Make `tree` the application's menu bar, with `keys`' shortcuts.
pub fn install(tree: &[Menu], keys: &Keymap) {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("the menu bar can only be built on the main thread");
        return;
    };
    let target = TARGET.with(|t| {
        t.borrow_mut()
            .get_or_insert_with(|| Target::new(mtm))
            .clone()
    });
    let app = NSApplication::sharedApplication(mtm);
    let bar = new_menu(mtm, &target, "Main");
    for m in tree {
        let menu = build(mtm, &target, &app, m.title, &m.items, keys);
        let top = new_item(mtm, m.title, None, None);
        top.setSubmenu(Some(&menu));
        bar.addItem(&top);
        match m.role {
            Role::Window => app.setWindowsMenu(Some(&menu)),
            Role::Help => app.setHelpMenu(Some(&menu)),
            Role::Plain => {}
        }
    }
    app.setMainMenu(Some(&bar));
}

/// A Bloom item was picked: queue what it asks for.
fn picked(tag: isize) {
    if tag >= RECENT {
        let dir = SHOWN.with(|s| {
            usize::try_from(tag - RECENT)
                .ok()
                .and_then(|i| s.borrow().get(i).cloned())
        });
        if let Some(dir) = dir {
            super::send(Action::OpenRecent(dir));
        }
    } else if let Some(c) = command(tag) {
        super::send(Action::Run(c));
    }
}

/// Enable, tick and title a Bloom item from the published state.
fn validate(item: &NSMenuItem) -> bool {
    let tag = item.tag();
    if tag >= RECENT {
        return true;
    }
    let Some(c) = command(tag) else { return true };
    let s = super::state();
    if let Some(base) = TITLES.with(|m| m.borrow().get(&tag).copied()) {
        let title = s.title(c, base);
        if item.title().to_string() != title {
            item.setTitle(&ns(&title));
        }
    }
    if let Some(on) = s.checked(c) {
        item.setState(if on {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
    }
    s.enabled(c)
}

/// Open Recent, as it opens: the recent projects, then Clear Menu.
fn fill_recent(target: &Target, menu: &NSMenu) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    menu.removeAllItems();
    // Projects moved or deleted since are left out.
    let recent: Vec<PathBuf> = super::state()
        .recent
        .into_iter()
        .filter(|d| d.join(crate::session::SESSION).is_file())
        .collect();
    let t: &AnyObject = target;
    for (i, dir) in recent.iter().enumerate() {
        let item = new_item(
            mtm,
            &crate::projects::name(dir),
            Some(sel!(runMenuItem:)),
            None,
        );
        // SAFETY: as in `command_item`.
        unsafe { item.setTarget(Some(t)) };
        item.setTag(RECENT + i as isize);
        item.setToolTip(Some(&ns(&dir.display().to_string())));
        menu.addItem(&item);
    }
    if !recent.is_empty() {
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    menu.addItem(&command_item(
        mtm,
        target,
        Command::ClearRecent,
        "Clear Menu",
        &Keymap {
            bindings: Vec::new(),
        },
    ));
    SHOWN.with(|s| *s.borrow_mut() = recent);
}

/// A key press the menus were asked about: claim it only for an AppKit
/// item's own shortcut, naming who handles it.
fn native_key(event: &NSEvent, target: *mut *mut AnyObject, action: *mut *const c_void) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let key = event
        .charactersIgnoringModifiers()
        .map(|s| s.to_string().to_lowercase())
        .unwrap_or_default();
    let flags = event.modifierFlags();
    let mods = Mods {
        cmd: flags.contains(NSEventModifierFlags::Command),
        shift: flags.contains(NSEventModifierFlags::Shift),
        alt: flags.contains(NSEventModifierFlags::Option),
        ctrl: flags.contains(NSEventModifierFlags::Control),
    };
    let Some(n) = [
        Native::Hide,
        Native::HideOthers,
        Native::Minimize,
        Native::FullScreen,
    ]
    .into_iter()
    .find(|n| n.shortcut().is_some_and(|s| s.key == key && s.mods == mods)) else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    let to: *mut AnyObject = if native_to_app(n) {
        Retained::as_ptr(&app).cast_mut().cast()
    } else {
        match app.keyWindow() {
            // The window stays alive in the application's window list after this reference goes.
            Some(w) => Retained::as_ptr(&w).cast_mut().cast(),
            None => return false,
        }
    };
    if target.is_null() || action.is_null() {
        return false;
    }
    // SAFETY: AppKit passes valid out-pointers; a SEL is a pointer-sized
    // value (objc2's `Sel` is a transparent non-null pointer).
    unsafe {
        *target = to;
        action.cast::<Sel>().write(native_selector(n));
    }
    true
}
