use crate::app::Desk;
use crate::layout::Pane;
use crate::theme::{ThemeAction, ThemeSelection};
use crate::ui_layout::LayoutAction;
use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui;
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags, NSMenu,
    NSMenuItem,
};
use objc2_foundation::{NSObject, NSString, ns_string};
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy)]
enum Command {
    Layout(LayoutAction),
    Theme(ThemeAction),
    DiffTools,
    CheckUpdate,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MenuState {
    arranging: bool,
    theme: ThemeSelection,
    visible: [bool; Pane::ALL.len()],
    blocked: bool,
}

struct TargetState {
    sender: Sender<Command>,
    context: egui::Context,
    items: RefCell<Vec<(Command, Retained<NSMenuItem>)>>,
    last_state: Cell<Option<MenuState>>,
}

define_class!(
    // SAFETY: NSObject permits subclassing and MenuTarget has no custom Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = TargetState]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(refdeskMenuAction:))]
        fn perform_action(&self, item: &NSMenuItem) {
            let state = self.ivars();
            if item.isEnabled()
                && let Some(&(command, _)) = state.items.borrow().get(item.tag() as usize)
                && state.sender.send(command).is_ok()
            {
                state.context.request_repaint();
            }
        }

        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, _item: &NSMenuItem) -> bool {
            // The existing application menu uses AppKit's automatic validation.
            self.ivars().last_state.get().is_some_and(|state| !state.blocked)
        }
    }
);

impl MenuTarget {
    fn item(&self, title: &str, key: &str, command: Command) -> Retained<NSMenuItem> {
        // SAFETY: The selector takes an NSMenuItem and this target stays alive with the workbench.
        let item = unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                self.mtm().alloc(),
                &NSString::from_str(title),
                Some(sel!(refdeskMenuAction:)),
                &NSString::from_str(key),
            );
            item.setTarget(Some(self));
            item
        };
        if !key.is_empty() {
            item.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
        }
        let mut items = self.ivars().items.borrow_mut();
        item.setTag(items.len() as isize);
        items.push((command, item.clone()));
        item
    }
}

pub(crate) struct NativeMenu {
    target: Retained<MenuTarget>,
    receiver: Receiver<Command>,
}

impl NativeMenu {
    pub(crate) fn install(ctx: &egui::Context, desk: &Desk) -> Result<Self> {
        let mtm = MainThreadMarker::new().context("macOS 菜单必须在主线程创建")?;
        let app = NSApplication::sharedApplication(mtm);
        let main = app.mainMenu().context("macOS 主菜单尚未初始化")?;
        let app_menu = main
            .itemAtIndex(0)
            .and_then(|item| item.submenu())
            .context("macOS 应用菜单尚未初始化")?;
        let (sender, receiver) = unbounded();
        let target = MenuTarget::alloc(mtm).set_ivars(TargetState {
            sender,
            context: ctx.clone(),
            items: RefCell::default(),
            last_state: Cell::new(None),
        });
        // SAFETY: The signature of NSObject's init method is correct.
        let target: Retained<MenuTarget> = unsafe { msg_send![super(target), init] };

        let update = target.item("检查更新…", "", Command::CheckUpdate);
        app_menu.insertItem_atIndex(&update, 1);
        let diff_tools = target.item("Diff 工具设置…", ",", Command::DiffTools);
        app_menu.insertItem_atIndex(&diff_tools, 3);
        app_menu.insertItem_atIndex(&NSMenuItem::separatorItem(mtm), 4);

        let view = submenu(mtm, &main, ns_string!("显示"));
        let layout = submenu(mtm, &view, ns_string!("布局"));
        layout.addItem(&target.item(
            LayoutAction::arrange_title(false),
            "",
            Command::Layout(LayoutAction::Arrange),
        ));
        for (label, worktree) in [("工作树预设", true), ("提交图预设", false)] {
            layout.addItem(&target.item(
                label,
                "",
                Command::Layout(LayoutAction::Preset { worktree }),
            ));
        }
        let panes = submenu(mtm, &layout, ns_string!("显示窗格"));
        for pane in Pane::ALL {
            panes.addItem(&target.item(
                pane.title(),
                "",
                Command::Layout(LayoutAction::Toggle(pane)),
            ));
        }
        layout.addItem(&NSMenuItem::separatorItem(mtm));
        for (label, action) in [
            ("保存布局到文件…", LayoutAction::Export),
            ("从文件载入布局…", LayoutAction::Import),
        ] {
            layout.addItem(&target.item(label, "", Command::Layout(action)));
        }

        let appearance = submenu(mtm, &view, ns_string!("外观"));
        appearance.addItem(&target.item("跟随系统", "", Command::Theme(ThemeAction::FollowSystem)));
        let system = submenu(mtm, &appearance, ns_string!("跟随系统配色"));
        appearance.addItem(&NSMenuItem::separatorItem(mtm));
        for (parent, labels, action) in [
            (
                &system,
                ["亮色时使用", "暗色时使用"],
                ThemeAction::SelectSystem as fn(usize) -> ThemeAction,
            ),
            (&appearance, ["亮色", "暗色"], ThemeAction::SelectManual),
        ] {
            for (mode, label) in [egui::Theme::Light, egui::Theme::Dark]
                .into_iter()
                .zip(labels)
            {
                let group = submenu(mtm, parent, &NSString::from_str(label));
                for (index, theme) in desk
                    .themes
                    .iter()
                    .enumerate()
                    .filter(|(_, theme)| theme.mode == mode)
                {
                    group.addItem(&target.item(&theme.name, "", Command::Theme(action(index))));
                }
            }
        }

        let menu = Self { target, receiver };
        menu.sync(desk);
        Ok(menu)
    }

    pub(crate) fn sync(&self, desk: &Desk) {
        let state = MenuState {
            arranging: desk.arranging_layout,
            theme: desk.theme_selection,
            visible: Pane::ALL.map(|pane| desk.settings.layout.root.has(pane)),
            blocked: desk.dialog.is_some() || desk.updater.visible(),
        };
        let target = self.target.ivars();
        let previous = target.last_state.replace(Some(state));
        if previous == Some(state) {
            return;
        }

        for (command, item) in target.items.borrow().iter() {
            let mut enabled = !state.blocked;
            match *command {
                Command::Layout(LayoutAction::Arrange) => {
                    if previous.is_none_or(|old| old.arranging != state.arranging) {
                        item.setTitle(&NSString::from_str(LayoutAction::arrange_title(
                            state.arranging,
                        )));
                    }
                }
                Command::Layout(LayoutAction::Toggle(pane)) => {
                    enabled &= desk.can_toggle_pane(pane);
                    set_checked(item, desk.settings.layout.root.has(pane));
                }
                Command::Theme(action) => set_checked(item, state.theme.is_selected(action)),
                _ => {}
            }
            item.setEnabled(enabled);
        }
    }
}

impl Desk {
    pub(crate) fn process_native_menu(&mut self, ctx: &egui::Context) {
        while let Some(command) = self
            .native_menu
            .as_ref()
            .and_then(|menu| menu.receiver.try_recv().ok())
        {
            if self.dialog.is_some() || self.updater.visible() {
                continue;
            }
            match command {
                Command::Layout(action) => self.apply_layout_action(action),
                Command::Theme(action) => self.change_theme(ctx, action),
                Command::DiffTools => self.tools_open = true,
                Command::CheckUpdate => self.updater.check(ctx, true),
            }
        }
    }
}

fn submenu(mtm: MainThreadMarker, parent: &NSMenu, title: &NSString) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(mtm.alloc(), title);
    menu.setAutoenablesItems(false);
    let item = NSMenuItem::new(mtm);
    item.setTitle(title);
    item.setSubmenu(Some(&menu));
    parent.addItem(&item);
    menu
}

fn set_checked(item: &NSMenuItem, checked: bool) {
    item.setState(if checked {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
}
