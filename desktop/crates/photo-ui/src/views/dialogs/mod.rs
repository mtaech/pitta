//! 弹窗家族模块（对应 §9.10）。

pub mod batch_confirm;
pub mod command_palette;
pub mod delete_confirm;
pub mod export_dialog;
pub mod import_dialog;
pub mod plugins_dialog;
pub mod rename_dialog;
pub mod settings;

pub use batch_confirm::render_batch_confirm_dialog;
pub use command_palette::render_command_palette_dialog;
pub use delete_confirm::render_delete_confirm_dialog;
pub use export_dialog::render_export_dialog;
pub use plugins_dialog::render_plugins_dialog;
pub use rename_dialog::render_rename_dialog;
pub use settings::{SettingsTab, render_settings_dialog};
