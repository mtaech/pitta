//! 修订号与失效域。
//!
//! 每个域一个单调递增修订号；订阅者按域比较是否需要刷新。

use std::sync::atomic::{AtomicU64, Ordering};

/// 修订号的值类型。
pub type Revision = u64;

/// 失效域。每个域一个单调递增修订号。
///
/// 与 photo-ui 旧机制的对应关系：
/// - `Library` 对应 `library_content_revision`
/// - `Lifer` 对应 `lifer_revision`
/// - `Pipeline` 对应 `pipeline_version`（随 `recompute_pipeline` 递增）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum RevisionDomain {
    /// 照片清单、元数据、识别、关键词、标签、画质。
    Library,
    /// 个人新种集合。
    Lifer,
    /// 筛选排序管线输出（display_order、stack_groups）。
    Pipeline,
    /// 选择集与焦点项。
    Selection,
    /// 当前照片的预览/调整/裁切数据。
    Preview,
    /// 布局与视图状态（view_mode、面板宽度、弹层开合）。
    View,
    /// 任务板快照（活跃任务、进度、完成态）。
    Tasks,
    /// 插件状态（已安装、槽位、通知）。
    Plugins,
    /// app_config。
    Config,
}

impl RevisionDomain {
    /// 全部 9 个域，按稳定顺序排列（用于遍历与序列化）。
    pub const ALL: [RevisionDomain; 9] = [
        RevisionDomain::Library,
        RevisionDomain::Lifer,
        RevisionDomain::Pipeline,
        RevisionDomain::Selection,
        RevisionDomain::Preview,
        RevisionDomain::View,
        RevisionDomain::Tasks,
        RevisionDomain::Plugins,
        RevisionDomain::Config,
    ];

    /// 域在修订号表中的下标。
    pub const fn index(self) -> usize {
        self as usize
    }

    /// 域的稳定名称（调试、快照与日志用）。
    pub const fn name(self) -> &'static str {
        match self {
            RevisionDomain::Library => "library",
            RevisionDomain::Lifer => "lifer",
            RevisionDomain::Pipeline => "pipeline",
            RevisionDomain::Selection => "selection",
            RevisionDomain::Preview => "preview",
            RevisionDomain::View => "view",
            RevisionDomain::Tasks => "tasks",
            RevisionDomain::Plugins => "plugins",
            RevisionDomain::Config => "config",
        }
    }

    /// 从稳定名称解析域。
    pub fn parse(name: &str) -> Option<RevisionDomain> {
        RevisionDomain::ALL.into_iter().find(|d| d.name() == name)
    }
}

/// 域的集合（按位表示）。批量提交时去重。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DomainSet(u16);

impl DomainSet {
    /// 空集合。
    pub const fn empty() -> Self {
        Self(0)
    }

    /// 只含一个域的集合。
    pub const fn single(d: RevisionDomain) -> Self {
        Self(1u16 << d.index())
    }

    /// 加入一个域，返回 self。
    pub fn insert(&mut self, d: RevisionDomain) {
        self.0 |= 1u16 << d.index();
    }

    /// 合并另一个集合，返回 self。
    pub fn union(mut self, other: DomainSet) -> Self {
        self.0 |= other.0;
        self
    }

    /// 是否包含某域。
    pub const fn contains(self, d: RevisionDomain) -> bool {
        self.0 & (1u16 << d.index()) != 0
    }

    /// 是否为空。
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// 域的个数。
    pub const fn len(self) -> usize {
        self.0.count_ones() as usize
    }

    /// 遍历集合内的域。
    pub fn iter(self) -> impl Iterator<Item = RevisionDomain> {
        RevisionDomain::ALL
            .into_iter()
            .filter(move |d| self.contains(*d))
    }
}

impl From<RevisionDomain> for DomainSet {
    fn from(d: RevisionDomain) -> Self {
        DomainSet::single(d)
    }
}

impl FromIterator<RevisionDomain> for DomainSet {
    fn from_iter<T: IntoIterator<Item = RevisionDomain>>(iter: T) -> Self {
        let mut set = DomainSet::empty();
        for d in iter {
            set.insert(d);
        }
        set
    }
}

impl Extend<RevisionDomain> for DomainSet {
    fn extend<T: IntoIterator<Item = RevisionDomain>>(&mut self, iter: T) {
        for d in iter {
            self.insert(d);
        }
    }
}

/// 修订号表，Copy 廉价读取；与数据同放在 StateStore 内。
///
/// `bump` 只由 `StateStore::apply` 在提交时调用；`get` 读取当前值。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Revisions([u64; 9]);

impl Revisions {
    /// 读取某域的当前修订号（初始为 0）。
    pub fn get(&self, d: RevisionDomain) -> Revision {
        self.0[d.index()]
    }

    /// 递增某域修订号并返回新值。
    pub fn bump(&mut self, d: RevisionDomain) -> Revision {
        let slot = &mut self.0[d.index()];
        *slot = slot.wrapping_add(1);
        *slot
    }

    /// 批量递增集合内全部域，返回各自的新值。
    pub fn bump_all(&mut self, domains: DomainSet) -> [(RevisionDomain, Revision); 9] {
        let mut out = [(RevisionDomain::Library, 0); 9];
        let mut n = 0;
        for d in domains.iter() {
            out[n] = (d, self.bump(d));
            n += 1;
        }
        out
    }

    /// 全部域的当前修订号快照。
    pub fn snapshot(&self) -> [(RevisionDomain, Revision); 9] {
        let mut out = [(RevisionDomain::Library, 0); 9];
        for (i, d) in RevisionDomain::ALL.into_iter().enumerate() {
            out[i] = (d, self.0[i]);
        }
        out
    }
}

/// 全局提交序号（跨线程单调递增）。与 `Revisions` 分开存放，便于原子读取。
#[derive(Debug, Default)]
pub struct CommitSequence(AtomicU64);

impl CommitSequence {
    /// 新建提交序号（从 0 开始）。
    pub fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// 读取当前提交序号。
    pub fn load(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    /// 递增并返回新的提交序号。
    pub fn bump(&self) -> u64 {
        self.0.fetch_add(1, Ordering::AcqRel) + 1
    }
}
