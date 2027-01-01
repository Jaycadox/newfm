//! A manual install can carry the document directly over the private
//! workspace socket. Retain the original file identity so saving still
//! detects a concurrent edit. Never serialize prompts or password fields.
use super::*;
use anyhow::{Result, ensure};
use std::ops::Range;

#[derive(serde::Serialize, serde::Deserialize)]
pub(in crate::ui) struct Buffer {
    source: code_io::Source,
    edits: Option<String>,
    selections: Vec<(Range<usize>, bool)>,
    offset: [f32; 2],
    language: String,
    was_pinned: bool,
    vim: Option<vim::Vim>,
    return_focus: bool,
}
impl Buffer {
    pub(super) fn fresh(
        source: code_io::Source,
        language: String,
        was_pinned: bool,
        vim: bool,
    ) -> Self {
        Self {
            source,
            edits: None,
            selections: Vec::new(),
            offset: [0.; 2],
            language,
            was_pinned,
            vim: vim.then(vim::Vim::default),
            return_focus: false,
        }
    }

    pub(in crate::ui) fn validate(&self) -> Result<()> {
        let text = self.edits.as_deref().unwrap_or(&self.source.text);
        ensure!(
            self.selections.len() <= 16384
                && self.selections.iter().all(|(range, _)| {
                    range.start <= range.end && text.get(range.clone()).is_some()
                }),
            "Cannot transfer the current text selection"
        );
        ensure!(
            self.offset.iter().all(|n| n.is_finite()),
            "Invalid editor position"
        );
        Ok(())
    }
}

impl Browser {
    // A manual restart can carry the buffer across. Never discard the undo
    // history of an unsaved document in an unattended restart.
    pub(in crate::ui) fn editor_blocks_auto_update(&self, cx: &App) -> bool {
        self.code.as_ref().is_some_and(|d| {
            d.busy || d.prompt.is_some() || d.field.is_some() || d.close_after || d.dirty(cx)
        })
    }

    pub(crate) fn remember_code_focus(&mut self, w: &Window, cx: &App) {
        if let Some(d) = self.code.as_mut()
            && d.input.read(cx).focus_handle(cx).is_focused(w)
        {
            d.return_focus = true;
        }
    }
    pub(crate) fn restore_code_focus(&mut self, w: &mut Window, cx: &mut App) -> bool {
        let Some(d) = &mut self.code else {
            return false;
        };
        if std::mem::take(&mut d.return_focus)
            && (self.workspace.active_here(w, Item::Preview)
                || self.workspace.full_window == Some(w.window_handle().window_id()))
        {
            d.focus(w, cx);
            return true;
        }
        false
    }
    pub(in crate::ui) fn snapshot_code(&self, cx: &App) -> Result<Option<Buffer>> {
        let Some(d) = &self.code else { return Ok(None) };
        ensure!(
            !d.busy && d.prompt.is_none() && d.field.is_none() && !d.close_after,
            "Finish the editor action before restarting"
        );
        ensure!(
            self.pinned.as_ref().is_some_and(|e| e.path == d.path),
            "The editor has changed. Finish editing before restarting."
        );
        let input = d.input.read(cx);
        let position = input.scroll_offset();
        Ok(Some(Buffer {
            source: code_io::Source {
                text: d.saved.to_string(),
                version: d.version,
                format: d.format,
            },
            edits: d.dirty(cx).then(|| input.value().to_string()),
            selections: input.selections(),
            offset: [position.x.into(), position.y.into()],
            language: d.language.clone(),
            was_pinned: d.was_pinned,
            vim: d.vim.clone(),
            return_focus: d.return_focus,
        }))
    }

    pub(in crate::ui) fn attach_code(
        &mut self,
        entry: Entry,
        buffer: Buffer,
        focus: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = entry.path.clone();
        let check = Check::detect(&path, &buffer.source.text);
        let saved: SharedString = buffer.source.text.into();
        let modified = buffer.edits.is_some();
        let initial = buffer
            .edits
            .map_or_else(|| saved.clone(), SharedString::from);
        let input = cx.new(|cx| {
            EditorState::new(w, cx)
                .line_number(true)
                .soft_wrap(false)
                .scroll_bounce(true)
                .context_menu(false)
                .default_value(initial)
        });
        let styles = input.update(cx, |ed, cx| {
            if !buffer.selections.is_empty() {
                ed.set_selections(buffer.selections, cx);
                ed.set_scroll_offset(point(px(buffer.offset[0]), px(buffer.offset[1])), cx);
            }
            ed.create_decorations_collection(vec![], cx)
        });
        cx.subscribe(&input, |s, input, event: &EditEvent, cx| {
            if matches!(event, EditEvent::Change)
                && let Some(d) = s.code.as_mut().filter(|d| d.input == input)
            {
                d.revision += 1;
                d.modified = d.dirty(cx);
                if !d.busy {
                    d.note.clear();
                }
                s.color_code(cx);
                cx.notify();
            }
        })
        .detach();
        self.pinned = Some(entry);
        self.strip_visible = false;
        self.text.selection = None;
        if focus {
            input.read(cx).focus_handle(cx).focus(w, cx);
        }
        self.code = Some(Draft {
            path,
            version: buffer.source.version,
            format: buffer.source.format,
            input,
            saved,
            was_pinned: buffer.was_pinned,
            prompt: None,
            field: None,
            note: String::new(),
            note_scroll: ScrollHandle::default(),
            error: false,
            busy: false,
            check,
            revision: 0,
            modified,
            coloring: Arc::new(()),
            styles,
            language: buffer.language,
            vim: buffer.vim,
            close_after: false,
            return_focus: buffer.return_focus,
        });
        self.color_code(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Buffer, code_io};

    #[test]
    fn preserve_the_original_version_and_only_accept_utf8_boundaries_in_the_draft() {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), [255, 254, b'a', 0, 13, 0, 10, 0]).unwrap();
        let source = code_io::open(f.path()).unwrap();
        let original = source.version;
        let mut buffer = Buffer::fresh(source, "Text".into(), true, true);
        buffer.edits = Some("🥭\n".into());
        buffer.selections.push((0..4, true));
        let mut copy: Buffer =
            serde_json::from_slice(&serde_json::to_vec(&buffer).unwrap()).unwrap();
        copy.validate().unwrap();
        assert_eq!(copy.source.version, original);
        assert_eq!(copy.source.text, "a\n");
        assert_eq!(copy.vim.as_ref().unwrap().status(), "NORMAL");
        copy.selections[0].0 = 1..4;
        assert!(copy.validate().is_err());
    }
}
