//! pitta-state：框架无关的数据真相源与状态机（无 nsh、无 gpui）。
//!
//! - S0 骨架：StateStore、Command、StateEvent、RevisionDomain（9 个）、Sink。
//! - S1 纯状态搬运：State 的数据真相源字段与无 cx 无 window 的纯方法。
//! - S2 修订号与事件：`StateStore::apply` / `subscribe` / `commit_from_task`。

pub mod dispatch;
pub mod revision;
pub mod state;
pub mod store;

pub use dispatch::{
    Applied, ChangeOrigin, Command, CommandError, FocusRequest, Notice, QuickFilter, ScrollAnchor,
    Sink, StateEvent, TaskSnapshot, ToastKind, context_menu_action_id,
};
pub use photo_config::StackMode;
pub use pitta_model::adjust::AdjustField;
pub use pitta_theme::LightsOutMode;
pub use revision::{DomainSet, Revision, RevisionDomain, Revisions};
pub use state::{
    ActiveDialog, ActivePluginPopover, ActivePluginToolWindows, CopyDraft, CopyOutcome, CopyScope,
    CropDraftSnapshot, DenoisedPreview, DiscoveryToast, PluginAlertStats, PluginBackgroundJob,
    PluginOverflowGroup, PluginPopoverPlacement, PluginsDialogState, ScanSkipRawReason,
    SettingsTab, SharedRecognizer, SharedSemanticBackend, SimilarityTarget, State, ViewMode,
};
pub use store::{StateStore, Subscription};

#[cfg(test)]
mod tests;
