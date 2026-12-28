//! 解码驱动宿主门控。
//!
//! 扩展点 `ExtensionPointId::DecodeProvider`（`decode.provider`）对应的内置驱动只有两个：
//! `builtin_image_decoder`（常规图像解码）与 `builtin_raw_decoder`（RAW 解码）。
//! 默认两者都启用，保持未装配插件系统时的行为；宿主（photo-ui 的 `AppState`）根据已启用
//! 插件的绑定调用 [`set_available_drivers`] 更新可用集合，解码入口据此提前拒绝。

use std::sync::atomic::{AtomicBool, Ordering};

/// 内置常规图像解码驱动名。
pub const DECODE_DRIVER_IMAGE: &str = "builtin_image_decoder";
/// 内置 RAW 解码驱动名。
pub const DECODE_DRIVER_RAW: &str = "builtin_raw_decoder";

const SUPPORTED_DECODE_DRIVERS: [&str; 2] = [DECODE_DRIVER_IMAGE, DECODE_DRIVER_RAW];

/// 返回宿主当前支持的全部内置解码驱动名。
pub fn supported_driver_names() -> &'static [&'static str] {
    &SUPPORTED_DECODE_DRIVERS
}

static IMAGE_DECODE_ENABLED: AtomicBool = AtomicBool::new(true);
static RAW_DECODE_ENABLED: AtomicBool = AtomicBool::new(true);

/// 设置当前可用的解码驱动集合。
///
/// - `None`：没有绑定（或插件系统未加载）→ 回退默认，内置图像与 RAW 解码均启用。
/// - `Some(drivers)`：按列表设置；只有列出 `builtin_image_decoder` / `builtin_raw_decoder`
///   才会启用对应能力，未列出或为空列表时对应驱动关闭。
pub fn set_available_drivers(drivers: Option<&[&str]>) {
    match drivers {
        None => {
            IMAGE_DECODE_ENABLED.store(true, Ordering::SeqCst);
            RAW_DECODE_ENABLED.store(true, Ordering::SeqCst);
        }
        Some(list) => {
            IMAGE_DECODE_ENABLED.store(list.contains(&DECODE_DRIVER_IMAGE), Ordering::SeqCst);
            RAW_DECODE_ENABLED.store(list.contains(&DECODE_DRIVER_RAW), Ordering::SeqCst);
        }
    }
}

/// 清空可用驱动覆盖，恢复默认（两个内置驱动都启用）。
pub fn clear_available_drivers() {
    set_available_drivers(None);
}

/// 常规图像解码驱动（`builtin_image_decoder`）是否启用。
pub fn is_image_decode_enabled() -> bool {
    IMAGE_DECODE_ENABLED.load(Ordering::SeqCst)
}

/// RAW 解码驱动（`builtin_raw_decoder`）是否启用。
pub fn is_raw_decode_enabled() -> bool {
    RAW_DECODE_ENABLED.load(Ordering::SeqCst)
}

/// 门控检查与后续解码之间的测试期互斥凭据。
///
/// 生产构建为空类型，不产生同步开销。单元测试里，门控用例会短暂持有独占锁切换全局驱动状态；
/// 其他测试进入受门控解码入口时先拿到共享锁并持有到入口返回，避免并行测试观察到半切换状态。
/// 同一线程嵌套进入受门控入口由线程局部深度计数去重，门控测试自身线程直接跳过共享锁。
pub(crate) struct DecodeGuard {
    #[cfg(test)]
    _read: Option<RwLockReadGuard<'static, ()>>,
    #[cfg(test)]
    nested: bool,
}

/// 取得调用方持有的门控凭据（生产构建为零成本空值）。
pub(crate) fn decode_guard() -> DecodeGuard {
    #[cfg(not(test))]
    {
        DecodeGuard {}
    }
    #[cfg(test)]
    {
        let (read, nested) = acquire_test_guard();
        DecodeGuard {
            _read: read,
            nested,
        }
    }
}

#[cfg(test)]
use std::cell::Cell;
#[cfg(test)]
use std::sync::{Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
#[cfg(test)]
use std::thread::{self, ThreadId};

#[cfg(test)]
static TEST_LOCK: OnceLock<RwLock<()>> = OnceLock::new();
#[cfg(test)]
static TEST_OWNER: OnceLock<Mutex<Option<ThreadId>>> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static TEST_READ_DEPTH: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
fn test_lock() -> &'static RwLock<()> {
    TEST_LOCK.get_or_init(|| RwLock::new(()))
}

#[cfg(test)]
fn test_owner() -> &'static Mutex<Option<ThreadId>> {
    TEST_OWNER.get_or_init(|| Mutex::new(None))
}

#[cfg(test)]
fn acquire_test_guard() -> (Option<RwLockReadGuard<'static, ()>>, bool) {
    let current = thread::current().id();
    if *test_owner().lock().unwrap_or_else(|e| e.into_inner()) == Some(current) {
        return (None, false);
    }
    let depth = TEST_READ_DEPTH.with(|d| {
        let value = d.get();
        d.set(value + 1);
        value
    });
    if depth > 0 {
        return (None, true);
    }
    (
        Some(test_lock().read().unwrap_or_else(|e| e.into_inner())),
        false,
    )
}

impl Drop for DecodeGuard {
    fn drop(&mut self) {
        #[cfg(test)]
        if self.nested || self._read.is_some() {
            TEST_READ_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        }
    }
}

/// 测试期独占切换全局驱动状态的凭据：Drop 时强制恢复默认并释放独占锁，
/// 即使断言失败也不会把禁用状态泄漏给后续测试。
#[cfg(test)]
pub(crate) struct TestIsolation {
    _guard: RwLockWriteGuard<'static, ()>,
}

#[cfg(test)]
pub(crate) fn test_isolate() -> TestIsolation {
    let guard = test_lock().write().unwrap_or_else(|e| e.into_inner());
    *test_owner().lock().unwrap_or_else(|e| e.into_inner()) = Some(thread::current().id());
    TestIsolation { _guard: guard }
}

#[cfg(test)]
impl Drop for TestIsolation {
    fn drop(&mut self) {
        set_available_drivers(None);
        *test_owner().lock().unwrap_or_else(|e| e.into_inner()) = None;
        // `_guard` 字段随后释放独占锁。
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_supported_driver_names_lists_builtin_drivers() {
        assert_eq!(
            supported_driver_names(),
            &[DECODE_DRIVER_IMAGE, DECODE_DRIVER_RAW]
        );
    }

    #[test]
    fn test_drivers_default_enabled() {
        let _guard = decode_guard();
        assert!(is_image_decode_enabled());
        assert!(is_raw_decode_enabled());
    }

    #[test]
    fn test_set_available_drivers_switches_and_none_restores() {
        let _iso = test_isolate();

        set_available_drivers(Some(&[DECODE_DRIVER_IMAGE]));
        assert!(is_image_decode_enabled());
        assert!(!is_raw_decode_enabled());

        set_available_drivers(Some(&[DECODE_DRIVER_RAW]));
        assert!(!is_image_decode_enabled());
        assert!(is_raw_decode_enabled());

        set_available_drivers(Some(&[]));
        assert!(!is_image_decode_enabled());
        assert!(!is_raw_decode_enabled());

        set_available_drivers(Some(&["unknown_driver"]));
        assert!(!is_image_decode_enabled());
        assert!(!is_raw_decode_enabled());

        set_available_drivers(Some(&[DECODE_DRIVER_IMAGE, DECODE_DRIVER_RAW]));
        assert!(is_image_decode_enabled());
        assert!(is_raw_decode_enabled());

        set_available_drivers(Some(&[DECODE_DRIVER_IMAGE]));
        set_available_drivers(None);
        assert!(is_image_decode_enabled());
        assert!(is_raw_decode_enabled());

        set_available_drivers(Some(&[]));
        clear_available_drivers();
        assert!(is_image_decode_enabled());
        assert!(is_raw_decode_enabled());
    }
}
