//! Pitta 内置插件驱动实现集中地。
//!
//! 这里放的是各扩展点的插件侧执行驱动（插件装配、驱动选择与纯插件逻辑）；
//! 宿主能力（解码、EXIF、地理数据、模板渲染、编码器）仍留在各自宿主 crate。

pub mod decode;
pub mod edit;
pub mod enhance;
pub mod events;
pub mod export;
pub mod geo;
pub mod metadata;

pub use enhance::denoise::{
    DenoiseError, DenoiseModelInfo, DenoiseProgress, ImageDenoiser,
    load_image_denoiser_from_registry,
};
pub use enhance::upscale::{
    DEFAULT_ALIGN_MULTIPLE, DEFAULT_OVERLAP, DEFAULT_SCALE, DEFAULT_STRENGTH, DEFAULT_TILE_SIZE,
    ImageUpscaler, SUPPORTED_DRIVER, SUPPORTED_SCALES, UpscaleError, UpscaleModelInfo,
    UpscaleProgress, load_image_upscaler_from_registry,
};
pub use events::{
    DRIVER_BUILTIN_LOG, DRIVER_BUILTIN_NOTIFY, EVENT_IMPORT_COMPLETED, EVENT_RECOGNITION_COMPLETED,
    EVENT_SCAN_COMPLETED, EVENT_STARTUP, PlannedPluginAction, PluginActionSource, PluginEvent,
    PluginEventDelivery, STARTUP_AUTOMATION_ON_ALIASES, automation_on_matches_event,
    is_startup_automation_on, plan_automation_event_action, plan_event_dispatch,
    plan_event_hook_action, plan_startup_automation_action, plan_startup_dispatch,
    render_plugin_event_message,
};
pub use export::transcoder::ExportTranscoder;
