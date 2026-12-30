//! One read-only text buffer: mouse selection can span log entries without
//! making filename rows selectable, and shortcuts stay in the focused pane.
use super::{Controller, Language, Theme, controller::HistoryEntry};
use eframe::egui::{
    self, Context, Id, TextEdit, Ui,
    text::{CCursorRange, LayoutJob, TextFormat},
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
};

#[derive(Default)]
pub(super) struct Activity {
    folder: Option<PathBuf>,
    digest: Option<(u64, Theme)>,
    layout: LayoutJob,
    selection: Option<CCursorRange>,
    popup: bool,
}

fn text_id() -> Id {
    Id::unique("read-only-activity-log")
}

impl Activity {
    pub(super) fn has_focus(&self, ctx: &Context) -> bool {
        self.popup || ctx.memory(|m| m.has_focus(text_id()))
    }

    pub(super) fn show(&mut self, ui: &mut Ui, c: &Controller, height: f32) {
        let id = text_id();
        if self.folder != c.folder {
            ui.memory_mut(|m| m.surrender_focus(id));
            *self = Self {
                folder: c.folder.clone(),
                ..Self::default()
            };
        }
        // Keep the text itself stable, not just the scrollbar: older entries
        // can roll out of the bounded history while the user is copying them.
        let hold = self.popup
            || ui.ctx().is_being_dragged(id)
            || (self.has_focus(ui.ctx()) && self.selection.is_some());
        if !hold {
            self.selection = None;
            self.sync(ui, c);
        }

        egui::ScrollArea::vertical()
            .id_salt("history")
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, false])
            .stick_to_bottom(!hold)
            .show(ui, |ui| self.text(ui, c.language, height));
    }

    fn sync(&mut self, ui: &Ui, c: &Controller) {
        let mut hash = DefaultHasher::new();
        c.language.code().hash(&mut hash);
        for item in &c.history {
            item.time.hash(&mut hash);
            item.display_message(c.language).hash(&mut hash);
            item.tag.hash(&mut hash);
            item.historical.hash(&mut hash);
        }
        // LayoutJob retains explicit colors even when the text is unchanged.
        let digest = (hash.finish(), c.theme);
        if self.digest == Some(digest) {
            return;
        }
        self.digest = Some(digest);
        let font = egui::TextStyle::Body.resolve(ui.style());
        self.layout = history_layout(&c.history, c.language, font, c.theme);
        // No old character ranges/undo state may point into a new snapshot.
        TextEdit::store_state(ui.ctx(), text_id(), Default::default());
    }

    fn text(&mut self, ui: &mut Ui, language: Language, height: f32) {
        let id = text_id();
        let mut text = self.layout.text.as_str();
        let mut colors = |ui: &Ui, _: &dyn egui::TextBuffer, width: f32| {
            let mut job = self.layout.clone();
            job.wrap.max_width = width;
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };
        let mut output = TextEdit::multiline(&mut text)
            .id(id)
            .frame(egui::Frame::NONE)
            .desired_width(f32::INFINITY)
            .desired_rows(1)
            .min_size(egui::vec2(0.0, height))
            .layouter(&mut colors)
            .show(ui);
        let response = &output.response;
        // TextEdit moves its caret on *any* mouse press. Preserve the original
        // selection when the secondary mouse button opens the context menu.
        let right = response.hovered() && ui.input(|i| i.pointer.secondary_down());
        if (right || self.popup) && self.selection.is_some() {
            output.state.cursor.set_char_range(self.selection);
            output.state.clone().store(ui.ctx(), id);
        }
        self.selection = output
            .state
            .cursor
            .range(&output.galley)
            .filter(|r| !r.is_empty());
        let selection = self.selection;
        let l = language;
        let mut select_all = false;
        response.context_menu(|ui| {
            if ui
                .add_enabled(
                    selection.is_some(),
                    egui::Button::new(l.pick("Copy", "복사")),
                )
                .on_hover_text(l.pick(
                    "Copy the selected activity text (Ctrl+C).",
                    "선택한 활동 기록을 복사합니다. (Ctrl+C)",
                ))
                .on_disabled_hover_text(l.pick(
                    "Drag across the text to select the part you want to copy.",
                    "복사할 내용을 드래그해 먼저 선택하세요.",
                ))
                .clicked()
                && let Some(range) = selection
            {
                ui.ctx().copy_text(range.slice_str(text).to_owned());
                ui.close();
            }
            if ui
                .button(l.pick("Select all", "전체 선택"))
                .on_hover_text(l.pick(
                    "Select all activity text, not files (Ctrl+A).",
                    "파일이 아닌 활동 기록 전체를 선택합니다. (Ctrl+A)",
                ))
                .clicked()
            {
                select_all = true;
                ui.close();
            }
            if ui
                .button(l.pick("Copy all", "전체 복사"))
                .on_hover_text(l.pick(
                    "Copy the entire activity log. To share a report without file names or paths, use Copy diagnostics.",
                    "활동 기록 전체를 복사합니다. 파일명과 경로를 제외하고 공유하려면 ‘진단 정보 복사’를 사용하세요.",
                ))
                .clicked()
            {
                ui.ctx().copy_text(text.to_owned());
                ui.close();
            }
            ui.separator();
            ui.weak(l.pick(
                "May include file names and paths.",
                "파일명과 경로가 포함될 수 있습니다.",
            ));
        });
        self.popup = response.context_menu_opened();
        if select_all {
            self.selection = Some(CCursorRange::select_all(&output.galley));
            output.state.cursor.set_char_range(self.selection);
            output.state.store(ui.ctx(), id);
            response.request_focus();
        }
        if !response.has_focus() && !self.popup {
            self.selection = None;
        }
    }
}

fn history_layout<'a>(
    items: impl IntoIterator<Item = &'a HistoryEntry>,
    l: Language,
    font_id: egui::FontId,
    theme: Theme,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let palette = theme.palette();
    let mut last = ("", String::new());
    for e in items {
        if last.0 != e.time || last.1.is_empty() {
            last = (
                &e.time,
                local_time(&e.time).unwrap_or_else(|| e.time.clone()),
            );
        }
        let prefix = if e.historical {
            l.pick("History ", "이전 ")
        } else {
            ""
        };
        let newline = if job.text.is_empty() { "" } else { "\n" };
        job.append(
            &format!("{newline}[{prefix}{}] {}", last.1, e.display_message(l)),
            0.0,
            TextFormat {
                font_id: font_id.clone(),
                color: palette.log_color(&e.tag, e.historical),
                line_height: Some(20.0),
                ..Default::default()
            },
        );
    }
    job
}

// Preserve the stored UTC value (also used by diagnostics). Only convert the
// controller's exact timestamp format; unknown/legacy text remains unchanged.
fn local_time(s: &str) -> Option<String> {
    use windows_sys::Win32::{
        Foundation::SYSTEMTIME, System::Time::SystemTimeToTzSpecificLocalTimeEx,
    };
    let s = s.strip_suffix(" UTC")?;
    if s.len() != 19
        || !s.is_ascii()
        || &s[4..5] != "-"
        || &s[7..8] != "-"
        || &s[10..11] != " "
        || &s[13..14] != ":"
        || &s[16..17] != ":"
    {
        return None;
    }
    let utc = SYSTEMTIME {
        wYear: s[..4].parse().ok()?,
        wMonth: s[5..7].parse().ok()?,
        wDay: s[8..10].parse().ok()?,
        wHour: s[11..13].parse().ok()?,
        wMinute: s[14..16].parse().ok()?,
        wSecond: s[17..].parse().ok()?,
        ..Default::default()
    };
    let mut local = SYSTEMTIME::default();
    // SAFETY: null selects the user's time zone. Both SYSTEMTIMEs are valid
    // and live across the call; failed conversions fall back to the raw stamp.
    if unsafe { SystemTimeToTzSpecificLocalTimeEx(std::ptr::null(), &utc, &mut local) } == 0 {
        return None;
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_uses_explorer_local_time_without_rewriting_original_history() {
        let entry = HistoryEntry {
            time: "2024-01-01 00:00:00 UTC".into(),
            message: "Failed".into(),
            message_ko: Some("실패".into()),
            tag: "error".into(),
            historical: false,
        };
        let local = crate::platform::format_local_time(1_704_067_200_000_000_000);
        let job = history_layout(
            [&entry],
            Language::Korean,
            egui::FontId::proportional(13.),
            Theme::Original,
        );
        assert_eq!(job.text, format!("[{local}] 실패"));
        assert_eq!(
            job.sections[0].format.color,
            Theme::Original.palette().error
        );
        assert!(entry.time.ends_with(" UTC"));
        assert_eq!(local_time("old record"), None);
    }

    #[test]
    fn changing_theme_recolors_cached_activity_without_new_entries() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(
            crate::state::StateStore::new(dir.path().join("profile")),
            false,
        );
        c.log("Same text", "info");
        let ctx = Context::default();
        let mut activity = Activity::default();
        let mut previous = None;
        for theme in [Theme::Original, Theme::Premium, Theme::Original] {
            c.set_theme(theme);
            let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| activity.sync(ui, &c));
            frame.textures_delta.clear();
            let color = activity.layout.sections.last().unwrap().format.color;
            assert_eq!(color, theme.palette().log_color("info", false));
            assert_ne!(previous, Some(color));
            previous = Some(color);
            assert!(activity.layout.text.ends_with("Same text"));
        }
    }

    #[test]
    fn readonly_text_copies_multiple_entries_and_freezes_while_selected() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(
            crate::state::StateStore::new(dir.path().join("profile")),
            false,
        );
        c.log("첫 파일", "success");
        c.log("file 2", "warning");
        let ctx = Context::default();
        let mut activity = Activity::default();
        let draw = |a: &mut Activity, c: &Controller, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| a.show(ui, c, 100.),
            );
            output.textures_delta.clear();
            output
        };
        let _ = draw(&mut activity, &c, vec![]);
        ctx.memory_mut(|m| m.request_focus(text_id()));
        let _ = draw(
            &mut activity,
            &c,
            vec![egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        assert!(activity.has_focus(&ctx));
        let saved = activity.layout.text.clone();
        let range = activity.selection.expect("Ctrl+A inside activity");
        assert_eq!(range.slice_str(&saved), saved);
        c.history.pop_front();
        c.log("file 3", "info");
        let next = draw(&mut activity, &c, vec![egui::Event::Copy]);
        assert_eq!(activity.layout.text, saved);
        assert!(
            next.platform_output.commands.iter().any(|command| {
                matches!(command, egui::OutputCommand::CopyText(s) if s == &saved)
            })
        );
        ctx.memory_mut(|m| m.surrender_focus(text_id()));
        let _ = draw(&mut activity, &c, vec![]);
        assert!(!activity.has_focus(&ctx));
        assert!(activity.layout.text.ends_with("file 3"));
    }
}
