use crate::layout::{Node, Pane};
use eframe::egui::{self, Key, Modifiers};

#[derive(Clone, Copy)]
struct Target {
    pane: Pane,
    layer: egui::LayerId,
    blocked: bool,
}

fn id(ctx: &egui::Context) -> egui::Id {
    egui::Id::new(("panel-shortcuts", ctx.viewport_id()))
}

fn target(ctx: &egui::Context) -> Option<Target> {
    let key = id(ctx);
    ctx.data(|d| d.get_temp(key))
}

pub fn begin(ui: &egui::Ui, layout: &Node, log_open: bool, blocked: bool) {
    let key = id(ui.ctx());
    let main = ui.layer_id();
    let previous = target(ui.ctx()).filter(|t| {
        if t.layer == main {
            layout.has(t.pane)
        } else {
            log_open
        }
    });
    let mut current = previous.unwrap_or(Target {
        pane: Pane::History,
        layer: main,
        blocked,
    });
    let opened = ui.data_mut(|data| {
        let log = key.with("log-open");
        let was_open = data.get_temp::<bool>(log).unwrap_or(false);
        data.insert_temp(log, log_open);
        log_open && !was_open
    });
    if opened {
        current.layer = egui::LayerId::new(egui::Order::Middle, egui::Id::new("path-log"));
        current.pane = Pane::History;
    }
    current.blocked = blocked;
    ui.data_mut(|d| d.insert_temp(key, current));
}

pub fn track(ui: &egui::Ui, pane: Pane, bounds: egui::Rect) {
    if ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(bounds) {
        activate(ui, pane);
    }
}

pub fn activate(ui: &egui::Ui, pane: Pane) {
    let key = id(ui.ctx());
    let blocked = target(ui.ctx()).is_some_and(|t| t.blocked);
    ui.data_mut(|d| {
        d.insert_temp(
            key,
            Target {
                pane,
                layer: ui.layer_id(),
                blocked,
            },
        )
    });
}

pub fn go_to(ui: &egui::Ui) -> bool {
    // Allow Ctrl+G immediately after picking a file in the same window.
    if target(ui.ctx()).is_some_and(|t| t.layer != ui.layer_id() || t.blocked)
        || !ui.memory(|m| m.allows_interaction(ui.layer_id()) && !m.any_popup_open())
    {
        return false;
    }
    ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::G))
}

pub fn active(ui: &egui::Ui, pane: Pane) -> bool {
    target(ui.ctx()).is_none_or(|t| !t.blocked && t.layer == ui.layer_id() && t.pane == pane)
        && ui.memory(|m| m.allows_interaction(ui.layer_id()) && !m.any_popup_open())
}

pub fn key(ui: &egui::Ui, pane: Pane, modifiers: Modifiers, key: Key) -> bool {
    active(ui, pane) && pressed(ui, modifiers, key)
}

// egui's consume_key also accepts extra Shift. Distinguish Log from Blame, etc.
pub fn pressed(ui: &egui::Ui, modifiers: Modifiers, key: Key) -> bool {
    ui.input_mut(|i| {
        let Some(at) = i.events.iter().position(|event| {
            matches!(event,
            egui::Event::Key { key:k, pressed:true, repeat:false, modifiers:m,.. }
            if *k==key && m.matches_exact(modifiers))
        }) else {
            return false;
        };
        i.events.remove(at);
        true
    })
}

pub fn workspace_ready(ui: &egui::Ui) -> bool {
    target(ui.ctx()).is_some_and(|t| !t.blocked && t.layer == ui.layer_id())
        && ui.memory(|m| m.allows_interaction(ui.layer_id()) && !m.any_popup_open())
}

pub fn pane_switch(ui: &egui::Ui) -> Option<Pane> {
    [
        (Key::Num1, Pane::Repositories),
        (Key::Num2, Pane::Branches),
        (Key::Num3, Pane::Files),
        (Key::Num4, Pane::Diff),
        (Key::Num5, Pane::History),
        (Key::Num6, Pane::Commit),
        (Key::Num7, Pane::Output),
        (Key::Num8, Pane::Directories),
    ]
    .into_iter()
    .find_map(|(key, pane)| pressed(ui, Modifiers::COMMAND | Modifiers::SHIFT, key).then_some(pane))
}

pub fn find(ui: &egui::Ui, pane: Pane) -> bool {
    key(ui, pane, Modifiers::COMMAND, Key::F)
}

pub fn escape(ui: &egui::Ui, pane: Pane) -> bool {
    key(ui, pane, Modifiers::NONE, Key::Escape)
}

pub fn change_step(ui: &egui::Ui) -> i8 {
    if key(ui, Pane::Diff, Modifiers::SHIFT, Key::F6) {
        -1
    } else if key(ui, Pane::Diff, Modifiers::NONE, Key::F6) {
        1
    } else {
        0
    }
}

pub fn editing(ui: &egui::Ui) -> bool {
    ui.memory(|m| m.focused())
        .is_some_and(|id| egui::TextEdit::load_state(ui.ctx(), id).is_some())
}

pub fn copy(ui: &egui::Ui, pane: Pane) -> bool {
    active(ui, pane)
        && !editing(ui)
        && ui.input_mut(|i| {
            i.events.contains(&egui::Event::Copy) || i.consume_key(Modifiers::COMMAND, Key::C)
        })
        && !ui.ctx().output(|o| {
            o.commands
                .iter()
                .any(|c| matches!(c, egui::OutputCommand::CopyText(_)))
        })
}

pub fn filter(ui: &mut egui::Ui, pane: Pane, hint: &str) -> String {
    let id = ui.id().with("panel-filter");
    let open = find(ui, pane);
    let mut query = ui
        .data_mut(|d| d.remove_temp::<String>(id))
        .unwrap_or_default();
    if open || !query.is_empty() || ui.memory(|m| m.has_focus(id)) {
        if escape(ui, pane) {
            ui.memory_mut(|m| m.surrender_focus(id));
            query.clear();
        } else {
            let edit = ui.add(
                crate::ui::filter_field(&mut query, hint)
                    .id(id)
                    .desired_width(f32::INFINITY),
            );
            if open {
                edit.request_focus();
            }
        }
    }
    let needle = query.to_lowercase();
    ui.data_mut(|d| d.insert_temp(id, query));
    needle
}

pub fn message_matches(ui: &mut egui::Ui, message: &str) -> bool {
    let query = filter(ui, Pane::Commit, "筛选提交说明…");
    if query.is_empty() {
        return false;
    }
    let mut found = false;
    egui::ScrollArea::vertical()
        .id_salt("message-matches")
        .max_height(ui.available_height() * 0.45)
        .show(ui, |ui| {
            for line in message
                .lines()
                .filter(|line| line.to_lowercase().contains(&query))
            {
                ui.label(line);
                found = true;
            }
            if !found {
                ui.weak("未找到");
            }
        });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, RawInput};
    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            modifiers,
            pressed: true,
            repeat: false,
            physical_key: None,
        }
    }

    #[test]
    fn smartgit_pane_keys_do_not_toggle_file_filters() {
        let ctx = egui::Context::default();
        for (key, pane) in [
            (Key::Num1, Pane::Repositories),
            (Key::Num2, Pane::Branches),
            (Key::Num3, Pane::Files),
            (Key::Num4, Pane::Diff),
            (Key::Num5, Pane::History),
            (Key::Num6, Pane::Commit),
            (Key::Num7, Pane::Output),
            (Key::Num8, Pane::Directories),
        ] {
            let _ = ctx.run(
                RawInput {
                    events: vec![press(key, Modifiers::COMMAND | Modifiers::SHIFT)],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        assert!(!pressed(ui, Modifiers::COMMAND, key));
                        assert_eq!(pane_switch(ui), Some(pane));
                        activate(ui, pane);
                        assert!(active(ui, pane));
                    });
                },
            );
        }
        for (mods, expected) in [(Modifiers::NONE, 1), (Modifiers::SHIFT, -1)] {
            let mut release = press(Key::F6, mods);
            if let Event::Key { pressed, .. } = &mut release {
                *pressed = false;
            }
            let _ = ctx.run(
                RawInput {
                    events: vec![press(Key::F6, mods), release],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        activate(ui, Pane::Diff);
                        assert_eq!(change_step(ui), expected);
                    });
                },
            );
        }
    }

    #[test]
    fn only_clicked_pane_handles_find_and_editing_precedes_copy() {
        let dir = tempfile::tempdir().unwrap();
        for theme in crate::theme::Theme::load(dir.path()) {
            let ctx = egui::Context::default();
            theme.apply(&ctx);
            let layout = crate::layout::WorkspaceLayout::default();
            let frame = |events, blocked, log| {
                let mut result = (false, String::new(), false, false);
                let _ = ctx.run(
                    RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            begin(ui, &layout.root, log, blocked);
                            track(ui, Pane::Repositories, ui.max_rect());
                            result.0 = find(ui, Pane::History);
                            result.1 = filter(ui, Pane::Repositories, "查找仓库");
                            result.2 = copy(ui, Pane::Repositories);
                            result.3 = go_to(ui);
                        });
                    },
                );
                result
            };
            frame(vec![], false, false);
            let pos = egui::pos2(30., 30.);
            for pressed in [true, false] {
                frame(
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    false,
                    false,
                );
            }
            assert!(frame(vec![Event::Copy], false, false).2);
            assert!(!frame(vec![press(Key::F, Modifiers::COMMAND)], false, false).0);
            assert_eq!(
                frame(vec![Event::Text("Repo".into())], false, false).1,
                "repo"
            );
            assert!(!frame(vec![Event::Copy], false, false).2);
            assert!(
                frame(vec![press(Key::Escape, Modifiers::NONE)], false, false)
                    .1
                    .is_empty()
            );
            assert!(!frame(vec![Event::Copy], true, false).2);
            assert!(!frame(vec![press(Key::G, Modifiers::COMMAND)], false, true).3);
            assert!(frame(vec![press(Key::G, Modifiers::COMMAND)], false, false).3);
        }
    }
}
