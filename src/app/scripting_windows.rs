//! The "Scripting" management window, and the windows the scripts themselves build.

use crate::ctx::Ctx;
use crate::inspector::Inspector;

use super::menu_action::MenuAction;
use super::scripting::{
  AnchorAlign, CustomInspectorRow, CustomInspectorWindow, ScriptManager, WindowAnchor,
};

pub(super) fn render_scripting_window(
  egui_ctx: &egui::Context,
  scripts: &mut ScriptManager,
  menu_actions: &mut Vec<MenuAction>,
) {
  let mut open = true;
  egui::Window::new("Scripting")
    .open(&mut open)
    .show(egui_ctx, |ui| {
      ui.horizontal(|ui| {
        if ui.button("Reload").clicked() {
          menu_actions.push(MenuAction::ReloadScripts);
        }
        ui.label(format!("dir: {}", scripts.dir_display()));
      });
      if let Some(err) = scripts.scan_error.as_ref() {
        ui.colored_label(egui::Color32::RED, err);
      }
      if scripts.entries.is_empty() {
        ui.label("No .rhai scripts found.");
      }
      let mut enabled_changed = false;
      for script in scripts.entries.iter_mut() {
        ui.separator();
        if ui
          .checkbox(&mut script.enabled, &script.name)
          .on_hover_text(script.path.display().to_string())
          .changed()
        {
          enabled_changed = true;
        }
        if let Err(err) = &script.compiled {
          ui.colored_label(egui::Color32::RED, format!("compile error: {err}"));
        }
        if let Some(err) = &script.runtime_error {
          ui.colored_label(
            egui::Color32::from_rgb(0xFF, 0x99, 0x00),
            format!("runtime error: {err}"),
          );
        }
      }
      if enabled_changed {
        scripts.persist_enabled();
      }
    });
  if !open {
    scripts.show_window = false;
  }
}

/// Draws the windows this frame's script run built.
pub(super) fn render_script_windows(
  egui_ctx: &egui::Context,
  ctx: &Ctx,
  inspector: &Inspector,
  windows: &[CustomInspectorWindow],
) {
  for (i, sw) in windows.iter().enumerate() {
    let mut window = egui::Window::new(&sw.title)
      .id(egui::Id::unique(("script_window", i, sw.title.as_str())))
      .title_bar(sw.title_bar);
    if let Some(anchor) = sw.anchor {
      window = window.anchor(
        to_align2(anchor),
        egui::vec2(anchor.offset.0, anchor.offset.1),
      );
    }
    window.show(egui_ctx, |ui| {
      egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .show(ui, |ui| {
          for row in &sw.rows {
            match row {
              CustomInspectorRow::Instance { label, instance } => {
                inspector.render(ui, ctx, label, instance, true);
              }
              CustomInspectorRow::Text(text) => {
                ui.label(text);
              }
            }
          }
        });
    });
  }
}

/// [`WindowAnchor`] -> `egui::Align2`. Kept here rather than in `scripting`
/// so that module stays free of an `egui` dependency.
fn to_align2(anchor: WindowAnchor) -> egui::Align2 {
  fn conv(a: AnchorAlign) -> egui::Align {
    match a {
      AnchorAlign::Min => egui::Align::Min,
      AnchorAlign::Center => egui::Align::Center,
      AnchorAlign::Max => egui::Align::Max,
    }
  }
  egui::Align2([conv(anchor.align.0), conv(anchor.align.1)])
}
