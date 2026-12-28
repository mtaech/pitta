//! 鸟类识别国家/地区定义、编码解析、学名同物异名归一化与离线分布数据加载。
//!
//! 统一支持三类地理范围：
//! - **全球（不限）**（`"GLOBAL"`）：无地区过滤与软先验惩罚，所有全球鸟种平等竞争；
//! - **国家/地区级**（如 `"CN"` / `"JP"` / `"US"`）：对非目标国家鸟种施加软先验降权，
//!   既压制异域近似种干扰，又不硬杀动物园/迷鸟/迁徙鸟；
//! - **中国省级**（如 `"浙江省"`）：保持既有 `bird_regions.json` 硬过滤口径，并结合
//!   可扩展的鸟类新旧学名同物异名归一表（[`TaxonSynonymTable`]），防止模型旧学名与新版名录
//!   （IOC / Clements / AviList）不对齐导致误杀本地常见鸟。
//!
//! 向后兼容约定：
//! - 历史空串 `""` 解析为 `RegionSelection::Country("CN")`（中国全国）；
//! - 历史省份名（如 `"浙江省"`）直接解析为 `RegionSelection::ChinaProvince("浙江省")`；
//! - 因此既有调用 `set_region("")` / `set_region("浙江省")` 行为 100% 不变。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

use serde::Deserialize;

/// 全球（不限地区）哨兵值。
pub const GLOBAL_COUNTRY_CODE: &str = "GLOBAL";
/// 中国国家代码（ISO 3166-1 alpha-2）。
pub const CHINA_COUNTRY_CODE: &str = "CN";
/// 离线中国省级鸟种分布文件名（位于 `data/taxon/`）。
pub const BIRD_REGIONS_JSON: &str = "bird_regions.json";
/// 离线全球各国鸟种分布文件名（位于 `data/taxon/`）。
pub const BIRD_COUNTRIES_JSON: &str = "bird_countries.json";

/// 省级行政区名称（与 `build_bird_regions.py` 用的 Aliyun DataV 区划一致），
/// 设置面板下拉与地区过滤取值共用。空串 = 全国（不过滤）。
pub const CHINA_PROVINCES: &[&str] = &[
    "北京市",
    "天津市",
    "河北省",
    "山西省",
    "内蒙古自治区",
    "辽宁省",
    "吉林省",
    "黑龙江省",
    "上海市",
    "江苏省",
    "浙江省",
    "安徽省",
    "福建省",
    "江西省",
    "山东省",
    "河南省",
    "湖北省",
    "湖南省",
    "广东省",
    "广西壮族自治区",
    "海南省",
    "重庆市",
    "四川省",
    "贵州省",
    "云南省",
    "西藏自治区",
    "陕西省",
    "甘肃省",
    "青海省",
    "宁夏回族自治区",
    "新疆维吾尔自治区",
    "台湾省",
    "香港特别行政区",
    "澳门特别行政区",
];

/// 内置常见鸟类新旧学名同物异名等价组（每组第 0 项为首选规范学名，组内双向等价）。
///
/// 覆盖 IOC / Clements / AviList 近年常见属名拆分与重组变更，避免模型输出旧学名与新版地理名录
/// （或反之）键名不一致导致省级过滤误杀本地常见鸟。
pub const BIRD_TAXON_SYNONYM_GROUPS: &[&[&str]] = &[
    // ── 鸻科 Charadriidae（Charadrius 拆分至 Thinornis / Anarhynchus / Eudromias）──
    &["Thinornis dubius", "Charadrius dubius"], // 金眶鸻
    &["Thinornis placidus", "Charadrius placidus"], // 长嘴剑鸻
    &[
        "Anarhynchus mongolus",
        "Charadrius mongolus",
        "Anarhynchus atrifrons",
        "Charadrius atrifrons",
    ], // 蒙古沙鸻 / 青藏沙鸻
    &["Anarhynchus leschenaultii", "Charadrius leschenaultii"], // 铁嘴沙鸻
    &["Anarhynchus alexandrinus", "Charadrius alexandrinus"], // 环颈鸻
    &["Anarhynchus dealbatus", "Charadrius dealbatus"], // 白脸鸻
    &["Anarhynchus veredus", "Charadrius veredus"], // 东方鸻
    &["Anarhynchus asiaticus", "Charadrius asiaticus"], // 红胸鸻
    &["Eudromias morinellus", "Charadrius morinellus"], // 小嘴鸻
    &["Vanellus gregarius", "Chettusia gregaria"], // 黄颊麦鸡
    &["Vanellus leucurus", "Chettusia leucura"], // 白尾麦鸡
    // ── 山雀科 Paridae（Parus / Periparus / Pardaliparus / Sittiparus / Poecile / Machlolophus）──
    &[
        "Pardaliparus venustulus",
        "Periparus venustulus",
        "Parus venustulus",
    ], // 黄腹山雀
    &["Periparus ater", "Parus ater"],                   // 煤山雀
    &["Periparus rubidiventris", "Parus rubidiventris"], // 黑冠山雀
    &["Sittiparus varius", "Poecile varius", "Parus varius"], // 杂色山雀
    &["Machlolophus spilonotus", "Parus spilonotus"],    // 黄颊山雀
    &["Poecile palustris", "Parus palustris"],           // 沼泽山雀
    &["Poecile montanus", "Parus montanus"],             // 褐头山雀
    &["Cyanistes cyanus", "Parus cyanus"],               // 灰蓝山雀
    // ── 鸭科 Anatidae（Anas 拆分至 Mareca / Spatula / Sibirionetta）──
    &["Mareca strepera", "Anas strepera"],        // 赤膀鸭
    &["Mareca falcata", "Anas falcata"],          // 罗纹鸭
    &["Mareca penelope", "Anas penelope"],        // 赤颈鸭
    &["Spatula querquedula", "Anas querquedula"], // 白眉鸭
    &["Spatula clypeata", "Anas clypeata"],       // 琵嘴鸭
    &["Sibirionetta formosa", "Anas formosa"],    // 花脸鸭
    // ── 鹭科 Ardeidae（Bubulcus / Egretta / Ixobrychus 归入 Ardea / Botaurus）──
    &[
        "Ardea ibis",
        "Bubulcus ibis",
        "Ardea coromanda",
        "Bubulcus coromandus",
    ], // 牛背鹭
    &[
        "Ardea intermedia",
        "Egretta intermedia",
        "Mesophoyx intermedia",
        "Ardea plumifera",
    ], // 中白鹭
    &["Ardea alba", "Egretta alba", "Casmerodius albus"], // 大白鹭
    &["Botaurus sinensis", "Ixobrychus sinensis"],        // 黄苇鳽
    &["Botaurus eurhythmus", "Ixobrychus eurhythmus"],    // 紫背苇鳽
    &["Botaurus cinnamomeus", "Ixobrychus cinnamomeus"],  // 栗苇鳽
    &[
        "Botaurus flavicollis",
        "Ixobrychus flavicollis",
        "Dupetor flavicollis",
    ], // 黑鳽
    &["Botaurus minutus", "Ixobrychus minutus"],          // 小苇鳽
    &["Urile urile", "Phalacrocorax urile"],              // 红脸鸬鹚
    // ── 鹰科 Accipitridae（Accipiter 拆分至 Astur / Tachyspiza / Lophospiza 等）──
    &["Astur gentilis", "Accipiter gentilis"], // 苍鹰
    &["Tachyspiza soloensis", "Accipiter soloensis"], // 赤腹鹰
    &["Tachyspiza gularis", "Accipiter gularis"], // 日本松雀鹰
    &["Tachyspiza virgata", "Accipiter virgatus"], // 松雀鹰
    &["Tachyspiza badia", "Accipiter badius"], // 褐耳鹰
    &["Lophospiza trivirgata", "Accipiter trivirgatus"], // 凤头鹰
    &["Clanga clanga", "Aquila clanga"],       // 乌雕
    &["Nisaetus nipalensis", "Spizaetus nipalensis"], // 鹰雕
    // ── 鸥科与鹬科 ──
    &["Chroicocephalus ridibundus", "Larus ridibundus"], // 红嘴鸥
    &[
        "Chroicocephalus saundersi",
        "Larus saundersi",
        "Saundersilarus saundersi",
    ], // 黑嘴鸥
    &["Ichthyaetus relictus", "Larus relictus"],         // 遗鸥
    &["Hydrocoloeus minutus", "Larus minutus"],          // 小鸥
    &["Thalasseus bergii", "Sterna bergii"],             // 大凤头燕鸥
    &["Thalasseus bernsteini", "Sterna bernsteini"],     // 中华凤头燕鸥
    &["Sternula albifrons", "Sterna albifrons"],         // 白额燕鸥
    &["Sternula saundersi", "Sterna saundersi"],         // 桑氏白额燕鸥
    &["Hydrobates tristrami", "Oceanodroma tristrami"],  // 褐翅叉尾海燕
    &["Calidris pugnax", "Philomachus pugnax"],          // 流苏鹬
    &["Calidris falcinellus", "Limicola falcinellus"],   // 阔嘴鹬
    &["Calidris pygmaea", "Eurynorhynchus pygmeus"],     // 勺嘴鹬
    // ── 啄木鸟科 / 拟啄木鸟科 / 鸽鸠 / 杜鹃 / 秧鸡 / 鸊鷉 / 鸮 ──
    &[
        "Yungipicus canicapillus",
        "Dendrocopos canicapillus",
        "Picoides canicapillus",
    ], // 星头啄木鸟
    &["Yungipicus kizuki", "Dendrocopos kizuki", "Picoides kizuki"], // 小星头啄木鸟
    &["Dryobates minor", "Dendrocopos minor"],                       // 小斑啄木鸟
    &["Leiopicus medius", "Dendrocopos medius"],                     // 中斑啄木鸟
    &["Psilopogon virens", "Megalaima virens"],                      // 大拟啄木鸟
    &["Psilopogon asiaticus", "Megalaima asiatica"],                 // 蓝喉拟啄木鸟
    &["Psilopogon haemacephalus", "Megalaima haemacephala"],         // 赤胸拟啄木鸟
    &["Psilopogon oorti", "Megalaima oorti"],                        // 黑眉拟啄木鸟
    &["Spilopelia chinensis", "Streptopelia chinensis"],             // 珠颈斑鸠
    &["Ramphiculus leclancheri", "Ptilinopus leclancheri"],          // 黑颏果鸠
    &["Cacomantis merulinus", "Cuculus merulinus"],                  // 八声杜鹃
    &["Hierococcyx sparverioides", "Cuculus sparverioides"],         // 鹰鹃
    &["Hierococcyx varius", "Cuculus varius"],                       // 普通鹰鹃
    &[
        "Hierococcyx hyperythrus",
        "Cuculus fugax",
        "Hierococcyx fugax",
    ], // 北棕腹鹰鹃
    &["Tachybaptus ruficollis", "Podiceps ruficollis"],              // 小䴙䴘
    &["Zapornia fusca", "Porzana fusca"],                            // 红胸田鸡
    &["Zapornia pusilla", "Porzana pusilla"],                        // 小田鸡
    &["Zapornia bicolor", "Amaurornis bicolor", "Porzana bicolor"],  // 黑尾田鸡
    &["Lewinia striata", "Gallirallus striatus"],                    // 蓝胸秧鸡
    &["Tyto javanica", "Tyto alba"],                                 // 仓鸮
    // ── 雀形目常见属名变更 ──
    &["Curruca curruca", "Sylvia curruca"], // 白喉林莺
    &["Curruca crassirostris", "Sylvia crassirostris"], // 东歌林莺
    &["Curruca atricapilla", "Sylvia atricapilla"], // 黑顶林莺
    &["Iduna pallida", "Hippolais pallida"], // 草绿篱莺
    &["Pterorhinus perspicillatus", "Garrulax perspicillatus"], // 黑脸噪鹛
    &["Pterorhinus sannio", "Garrulax sannio"], // 白颊噪鹛
    &["Pterorhinus chinensis", "Garrulax chinensis"], // 黑喉噪鹛
    &["Pterorhinus pectoralis", "Garrulax pectoralis"], // 黑领噪鹛
    &["Pterorhinus ruficeps", "Garrulax ruficeps"], // 台湾白喉噪鹛
    &["Pterorhinus gularis", "Garrulax gularis"], // 栗臀噪鹛
    &["Argya gularis", "Turdoides gularis"], // 白喉鸫鹛
    &["Argya striata", "Turdoides striata"], // 丛林鸫鹛
    &["Larvivora cyane", "Luscinia cyane"], // 蓝歌鸲
    &["Larvivora sibilans", "Luscinia sibilans"], // 红尾歌鸲
    &[
        "Larvivora komadori",
        "Erithacus komadori",
        "Luscinia komadori",
    ], // 琉球歌鸲
    &["Calliope calliope", "Luscinia calliope"], // 红喉歌鸲
    &["Calliope pectoralis", "Luscinia pectoralis"], // 黑胸歌鸲
    &["Cyanecula svecica", "Luscinia svecica"], // 蓝喉歌鸲
    &["Tarsiger cyanurus", "Tarsiger albocoeruleus"], // 红胁蓝尾鸲 / 祁连山蓝尾鸲
    &["Rubigula flaviventris", "Pycnonotus flaviventris"], // 黑冠黄鹎
    &[
        "Microtarsus melanocephalos",
        "Brachypodius melanocephalos",
        "Pycnonotus melanocephalos",
    ], // 黑头鹎
    &["Pachyglossa agilis", "Dicaeum agile"], // 厚嘴啄花鸟
    &["Chloropsis moluccensis", "Chloropsis cochinchinensis"], // 蓝翅叶鹎
    &["Cinnyris ornatus", "Cinnyris jugularis"], // 黄腹花蜜鸟
    &[
        "Kurochkinegramma hypogrammicum",
        "Hypogramma hypogrammicum",
        "Arachnothera hypogrammica",
    ], // 蓝枕花蜜鸟
    &["Hirundo javanica", "Hirundo tahitica"], // 洋燕
    &["Lalage melaschistos", "Coracina melaschistos"], // 暗灰鹃鵙
    &["Spodiopsar cineraceus", "Sturnus cineraceus"], // 灰椋鸟
    &["Spodiopsar sericeus", "Sturnus sericeus"], // 丝光椋鸟
    &[
        "Agropsar sturninus",
        "Sturnus sturninus",
        "Sturnia sturnina",
    ], // 北椋鸟
    &[
        "Agropsar philippensis",
        "Sturnus philippensis",
        "Sturnia philippensis",
    ], // 紫背椋鸟
    &["Sturnia sinensis", "Sturnus sinensis"], // 灰背椋鸟
    &["Gracupica nigricollis", "Sturnus nigricollis"], // 黑领椋鸟
    &["Acridotheres cristatellus", "Aethiopsar cristatellus"], // 八哥
    &[
        "Cecropis daurica",
        "Cecropis rufula",
        "Cecropis melanocrissus",
        "Hirundo daurica",
    ], // 金腰燕
    &["Ptyonoprogne rupestris", "Hirundo rupestris"], // 岩燕
    &["Chloris sinica", "Carduelis sinica"], // 金翅雀
    &["Spinus spinus", "Carduelis spinus"], // 黄雀
    &["Linaria cannabina", "Carduelis cannabina"], // 赤胸朱顶雀
    &["Acanthis flammea", "Carduelis flammea"], // 白腰朱顶雀
    &["Schoeniclus schoeniclus", "Emberiza schoeniclus"], // 芦鹀
    &["Cyanopica cyanus", "Cyanopica cyana"], // 灰喜鹊
    &["Pica serica", "Pica pica"],          // 喜鹊
    &["Coloeus dauuricus", "Corvus dauuricus"], // 达乌里寒鸦
];

/// 将学名规范化为标准双名法大小写与单空格格式（`Genus species`）。
pub fn normalize_scientific_name(name: &str) -> String {
    let mut parts = name.split_whitespace();
    let Some(first) = parts.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(name.len());
    let mut chars = first.chars();
    if let Some(ch) = chars.next() {
        for upper in ch.to_uppercase() {
            out.push(upper);
        }
        for lower in chars.as_str().to_lowercase().chars() {
            out.push(lower);
        }
    }
    for part in parts {
        out.push(' ');
        out.push_str(&part.to_lowercase());
    }
    out
}

/// 可扩展的鸟类新旧学名同物异名归一表。
///
/// 维护规范化学名（`Genus species`）之间的双向等价关系：
/// - 内置 [`BIRD_TAXON_SYNONYM_GROUPS`]；
/// - 支持运行时通过 [`Self::register_pair`] / [`Self::register_group`] 动态合并扩展；
/// - 供省级/国家级地理先验查询与离线分布索引构建统一使用。
#[derive(Debug, Clone)]
pub struct TaxonSynonymTable {
    name_to_group: HashMap<String, usize>,
    groups: Vec<Vec<String>>,
}

impl Default for TaxonSynonymTable {
    fn default() -> Self {
        Self::builtin()
    }
}

impl TaxonSynonymTable {
    /// 构造空的同物异名表（便于单测或自定义名录映射）。
    pub fn empty() -> Self {
        Self {
            name_to_group: HashMap::new(),
            groups: Vec::new(),
        }
    }

    /// 构造内置常见鸟类新旧学名同物异名表。
    pub fn builtin() -> Self {
        let mut table = Self::empty();
        for group in BIRD_TAXON_SYNONYM_GROUPS {
            table.register_group(group);
        }
        table
    }

    /// 注册一对双向同物异名（若任一学名已属于既有等价组，则自动合并两组）。
    pub fn register_pair(&mut self, name_a: &str, name_b: &str) {
        self.register_group(&[name_a, name_b]);
    }

    /// 注册一组互为同物异名的学名（自动去重并合并相交等价类）。
    pub fn register_group(&mut self, names: &[&str]) {
        let mut normalized = Vec::with_capacity(names.len());
        for &raw in names {
            let norm = normalize_scientific_name(raw);
            if !norm.is_empty() && !normalized.contains(&norm) {
                normalized.push(norm);
            }
        }
        if normalized.len() < 2 {
            return;
        }

        let mut existing_groups: Vec<usize> = normalized
            .iter()
            .filter_map(|n| self.name_to_group.get(n).copied())
            .collect();
        existing_groups.sort_unstable();
        existing_groups.dedup();

        let target_idx = if let Some(&first_idx) = existing_groups.first() {
            for &merge_idx in existing_groups.iter().skip(1) {
                let moved = std::mem::take(&mut self.groups[merge_idx]);
                for member in moved {
                    self.name_to_group.insert(member.clone(), first_idx);
                    if !self.groups[first_idx].contains(&member) {
                        self.groups[first_idx].push(member);
                    }
                }
            }
            first_idx
        } else {
            let idx = self.groups.len();
            self.groups.push(Vec::new());
            idx
        };

        for norm in normalized {
            self.name_to_group.insert(norm.clone(), target_idx);
            if !self.groups[target_idx].contains(&norm) {
                self.groups[target_idx].push(norm);
            }
        }
    }

    /// 返回该学名对应的规范代表学名（未收录于同物异名表时返回规范化后的原学名）。
    pub fn canonical_name(&self, scientific_name: &str) -> String {
        let norm = normalize_scientific_name(scientific_name);
        if norm.is_empty() {
            return norm;
        }
        if let Some(&idx) = self.name_to_group.get(&norm)
            && let Some(primary) = self.groups.get(idx).and_then(|g| g.first())
        {
            return primary.clone();
        }
        norm
    }

    /// 返回与该学名等价的全部规范学名（含自身，未收录时仅返回 `[规范化自身]`）。
    pub fn synonyms_of(&self, scientific_name: &str) -> Vec<String> {
        let norm = normalize_scientific_name(scientific_name);
        if norm.is_empty() {
            return Vec::new();
        }
        if let Some(&idx) = self.name_to_group.get(&norm)
            && let Some(group) = self.groups.get(idx)
            && !group.is_empty()
        {
            return group.clone();
        }
        vec![norm]
    }

    /// 判断两个学名是否规范等价（同一学名或互为同物异名）。
    pub fn are_synonyms(&self, a: &str, b: &str) -> bool {
        let na = normalize_scientific_name(a);
        let nb = normalize_scientific_name(b);
        if na.is_empty() || nb.is_empty() {
            return false;
        }
        if na == nb {
            return true;
        }
        match (self.name_to_group.get(&na), self.name_to_group.get(&nb)) {
            (Some(ga), Some(gb)) => ga == gb,
            _ => false,
        }
    }
}

/// 获取全局共享的内置鸟类学名同物异名归一表。
pub fn default_bird_synonym_table() -> &'static TaxonSynonymTable {
    static TABLE: OnceLock<TaxonSynonymTable> = OnceLock::new();
    TABLE.get_or_init(TaxonSynonymTable::builtin)
}

/// 使用内置同物异名表将鸟类学名归一到首选规范学名。
pub fn canonical_bird_scientific_name(scientific_name: &str) -> String {
    default_bird_synonym_table().canonical_name(scientific_name)
}

/// 使用内置同物异名表获取鸟类学名的全部双向等价学名（含自身）。
pub fn bird_scientific_name_synonyms(scientific_name: &str) -> Vec<String> {
    default_bird_synonym_table().synonyms_of(scientific_name)
}

/// 使用内置同物异名表判断两个鸟类学名是否等价。
pub fn are_bird_scientific_names_synonymous(a: &str, b: &str) -> bool {
    default_bird_synonym_table().are_synonyms(a, b)
}

/// 下拉框国家/地区候选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountryOption {
    /// 选项值：`"GLOBAL"` 或 ISO 3166-1 alpha-2 大写国家码（如 `"CN"`, `"JP"`）
    pub code: &'static str,
    /// 中文展示名
    pub zh: &'static str,
    /// 英文名（便于搜索框按英文检索）
    pub en: &'static str,
}

impl CountryOption {
    /// 供可搜索下拉框使用的展示标签（含中文与代码/英文提示）。
    pub fn display_label(&self) -> String {
        if self.code == GLOBAL_COUNTRY_CODE {
            "全球（不限地区）".to_string()
        } else if self.code == CHINA_COUNTRY_CODE {
            "中国 (CN)".to_string()
        } else {
            format!("{} ({})", self.zh, self.code)
        }
    }
}

/// 全球国家/地区清单（置顶「中国」与「全球」，其后按观鸟热门度与洲际顺序排列，
/// 覆盖全球主要及绝大多数 ISO 3166-1 alpha-2 国家/地区；香港/澳门/台湾归入「中国」二级省份列表）。
pub const COUNTRY_OPTIONS: &[CountryOption] = &[
    // ── 置顶常用 ──
    CountryOption {
        code: "CN",
        zh: "中国",
        en: "China",
    },
    CountryOption {
        code: "GLOBAL",
        zh: "全球（不限地区）",
        en: "Global / Worldwide",
    },
    // ── 亚洲 ──
    CountryOption {
        code: "JP",
        zh: "日本",
        en: "Japan",
    },
    CountryOption {
        code: "KR",
        zh: "韩国",
        en: "South Korea",
    },
    CountryOption {
        code: "TH",
        zh: "泰国",
        en: "Thailand",
    },
    CountryOption {
        code: "MY",
        zh: "马来西亚",
        en: "Malaysia",
    },
    CountryOption {
        code: "SG",
        zh: "新加坡",
        en: "Singapore",
    },
    CountryOption {
        code: "VN",
        zh: "越南",
        en: "Vietnam",
    },
    CountryOption {
        code: "ID",
        zh: "印度尼西亚",
        en: "Indonesia",
    },
    CountryOption {
        code: "PH",
        zh: "菲律宾",
        en: "Philippines",
    },
    CountryOption {
        code: "IN",
        zh: "印度",
        en: "India",
    },
    CountryOption {
        code: "LK",
        zh: "斯里兰卡",
        en: "Sri Lanka",
    },
    CountryOption {
        code: "NP",
        zh: "尼泊尔",
        en: "Nepal",
    },
    CountryOption {
        code: "BT",
        zh: "不丹",
        en: "Bhutan",
    },
    CountryOption {
        code: "MM",
        zh: "缅甸",
        en: "Myanmar",
    },
    CountryOption {
        code: "LA",
        zh: "老挝",
        en: "Laos",
    },
    CountryOption {
        code: "KH",
        zh: "柬埔寨",
        en: "Cambodia",
    },
    CountryOption {
        code: "MN",
        zh: "蒙古",
        en: "Mongolia",
    },
    CountryOption {
        code: "KZ",
        zh: "哈萨克斯坦",
        en: "Kazakhstan",
    },
    CountryOption {
        code: "UZ",
        zh: "乌兹别克斯坦",
        en: "Uzbekistan",
    },
    CountryOption {
        code: "KG",
        zh: "吉尔吉斯斯坦",
        en: "Kyrgyzstan",
    },
    CountryOption {
        code: "TJ",
        zh: "塔吉克斯坦",
        en: "Tajikistan",
    },
    CountryOption {
        code: "TM",
        zh: "土库曼斯坦",
        en: "Turkmenistan",
    },
    CountryOption {
        code: "PK",
        zh: "巴基斯坦",
        en: "Pakistan",
    },
    CountryOption {
        code: "BD",
        zh: "孟加拉国",
        en: "Bangladesh",
    },
    CountryOption {
        code: "AF",
        zh: "阿富汗",
        en: "Afghanistan",
    },
    CountryOption {
        code: "IR",
        zh: "伊朗",
        en: "Iran",
    },
    CountryOption {
        code: "IQ",
        zh: "伊拉克",
        en: "Iraq",
    },
    CountryOption {
        code: "TR",
        zh: "土耳其",
        en: "Turkey",
    },
    CountryOption {
        code: "GE",
        zh: "格鲁吉亚",
        en: "Georgia",
    },
    CountryOption {
        code: "AM",
        zh: "亚美尼亚",
        en: "Armenia",
    },
    CountryOption {
        code: "AZ",
        zh: "阿塞拜疆",
        en: "Azerbaijan",
    },
    CountryOption {
        code: "IL",
        zh: "以色列",
        en: "Israel",
    },
    CountryOption {
        code: "JO",
        zh: "约旦",
        en: "Jordan",
    },
    CountryOption {
        code: "OM",
        zh: "阿曼",
        en: "Oman",
    },
    CountryOption {
        code: "AE",
        zh: "阿联酋",
        en: "United Arab Emirates",
    },
    CountryOption {
        code: "SA",
        zh: "沙特阿拉伯",
        en: "Saudi Arabia",
    },
    CountryOption {
        code: "QA",
        zh: "卡塔尔",
        en: "Qatar",
    },
    CountryOption {
        code: "KW",
        zh: "科威特",
        en: "Kuwait",
    },
    CountryOption {
        code: "BH",
        zh: "巴林",
        en: "Bahrain",
    },
    CountryOption {
        code: "YE",
        zh: "也门",
        en: "Yemen",
    },
    CountryOption {
        code: "LB",
        zh: "黎巴嫩",
        en: "Lebanon",
    },
    CountryOption {
        code: "SY",
        zh: "叙利亚",
        en: "Syria",
    },
    CountryOption {
        code: "CY",
        zh: "塞浦路斯",
        en: "Cyprus",
    },
    CountryOption {
        code: "BN",
        zh: "文莱",
        en: "Brunei",
    },
    CountryOption {
        code: "TL",
        zh: "东帝汶",
        en: "Timor-Leste",
    },
    CountryOption {
        code: "MV",
        zh: "马尔代夫",
        en: "Maldives",
    },
    CountryOption {
        code: "KP",
        zh: "朝鲜",
        en: "North Korea",
    },
    // ── 大洋洲 ──
    CountryOption {
        code: "AU",
        zh: "澳大利亚",
        en: "Australia",
    },
    CountryOption {
        code: "NZ",
        zh: "新西兰",
        en: "New Zealand",
    },
    CountryOption {
        code: "PG",
        zh: "巴布亚新几内亚",
        en: "Papua New Guinea",
    },
    CountryOption {
        code: "FJ",
        zh: "斐济",
        en: "Fiji",
    },
    CountryOption {
        code: "SB",
        zh: "所罗门群岛",
        en: "Solomon Islands",
    },
    CountryOption {
        code: "VU",
        zh: "瓦努阿图",
        en: "Vanuatu",
    },
    CountryOption {
        code: "NC",
        zh: "新喀里多尼亚",
        en: "New Caledonia",
    },
    CountryOption {
        code: "WS",
        zh: "萨摩亚",
        en: "Samoa",
    },
    CountryOption {
        code: "TO",
        zh: "汤加",
        en: "Tonga",
    },
    CountryOption {
        code: "PW",
        zh: "帕劳",
        en: "Palau",
    },
    CountryOption {
        code: "PF",
        zh: "法属波利尼西亚",
        en: "French Polynesia",
    },
    // ── 欧洲 ──
    CountryOption {
        code: "GB",
        zh: "英国",
        en: "United Kingdom",
    },
    CountryOption {
        code: "DE",
        zh: "德国",
        en: "Germany",
    },
    CountryOption {
        code: "FR",
        zh: "法国",
        en: "France",
    },
    CountryOption {
        code: "ES",
        zh: "西班牙",
        en: "Spain",
    },
    CountryOption {
        code: "PT",
        zh: "葡萄牙",
        en: "Portugal",
    },
    CountryOption {
        code: "IT",
        zh: "意大利",
        en: "Italy",
    },
    CountryOption {
        code: "CH",
        zh: "瑞士",
        en: "Switzerland",
    },
    CountryOption {
        code: "AT",
        zh: "奥地利",
        en: "Austria",
    },
    CountryOption {
        code: "NL",
        zh: "荷兰",
        en: "Netherlands",
    },
    CountryOption {
        code: "BE",
        zh: "比利时",
        en: "Belgium",
    },
    CountryOption {
        code: "LU",
        zh: "卢森堡",
        en: "Luxembourg",
    },
    CountryOption {
        code: "IE",
        zh: "爱尔兰",
        en: "Ireland",
    },
    CountryOption {
        code: "NO",
        zh: "挪威",
        en: "Norway",
    },
    CountryOption {
        code: "SE",
        zh: "瑞典",
        en: "Sweden",
    },
    CountryOption {
        code: "FI",
        zh: "芬兰",
        en: "Finland",
    },
    CountryOption {
        code: "DK",
        zh: "丹麦",
        en: "Denmark",
    },
    CountryOption {
        code: "IS",
        zh: "冰岛",
        en: "Iceland",
    },
    CountryOption {
        code: "PL",
        zh: "波兰",
        en: "Poland",
    },
    CountryOption {
        code: "CZ",
        zh: "捷克",
        en: "Czechia",
    },
    CountryOption {
        code: "SK",
        zh: "斯洛伐克",
        en: "Slovakia",
    },
    CountryOption {
        code: "HU",
        zh: "匈牙利",
        en: "Hungary",
    },
    CountryOption {
        code: "RO",
        zh: "罗马尼亚",
        en: "Romania",
    },
    CountryOption {
        code: "BG",
        zh: "保加利亚",
        en: "Bulgaria",
    },
    CountryOption {
        code: "GR",
        zh: "希腊",
        en: "Greece",
    },
    CountryOption {
        code: "HR",
        zh: "克罗地亚",
        en: "Croatia",
    },
    CountryOption {
        code: "SI",
        zh: "斯洛文尼亚",
        en: "Slovenia",
    },
    CountryOption {
        code: "RS",
        zh: "塞尔维亚",
        en: "Serbia",
    },
    CountryOption {
        code: "BA",
        zh: "波黑",
        en: "Bosnia and Herzegovina",
    },
    CountryOption {
        code: "ME",
        zh: "黑山",
        en: "Montenegro",
    },
    CountryOption {
        code: "AL",
        zh: "阿尔巴尼亚",
        en: "Albania",
    },
    CountryOption {
        code: "MK",
        zh: "北马其顿",
        en: "North Macedonia",
    },
    CountryOption {
        code: "UA",
        zh: "乌克兰",
        en: "Ukraine",
    },
    CountryOption {
        code: "BY",
        zh: "白俄罗斯",
        en: "Belarus",
    },
    CountryOption {
        code: "MD",
        zh: "摩尔多瓦",
        en: "Moldova",
    },
    CountryOption {
        code: "EE",
        zh: "爱沙尼亚",
        en: "Estonia",
    },
    CountryOption {
        code: "LV",
        zh: "拉脱维亚",
        en: "Latvia",
    },
    CountryOption {
        code: "LT",
        zh: "立陶宛",
        en: "Lithuania",
    },
    CountryOption {
        code: "RU",
        zh: "俄罗斯",
        en: "Russia",
    },
    CountryOption {
        code: "MT",
        zh: "马耳他",
        en: "Malta",
    },
    // ── 北美洲 ──
    CountryOption {
        code: "US",
        zh: "美国",
        en: "United States",
    },
    CountryOption {
        code: "CA",
        zh: "加拿大",
        en: "Canada",
    },
    CountryOption {
        code: "MX",
        zh: "墨西哥",
        en: "Mexico",
    },
    CountryOption {
        code: "CR",
        zh: "哥斯达黎加",
        en: "Costa Rica",
    },
    CountryOption {
        code: "PA",
        zh: "巴拿马",
        en: "Panama",
    },
    CountryOption {
        code: "GT",
        zh: "危地马拉",
        en: "Guatemala",
    },
    CountryOption {
        code: "BZ",
        zh: "伯利兹",
        en: "Belize",
    },
    CountryOption {
        code: "HN",
        zh: "洪都拉斯",
        en: "Honduras",
    },
    CountryOption {
        code: "NI",
        zh: "尼加拉瓜",
        en: "Nicaragua",
    },
    CountryOption {
        code: "SV",
        zh: "萨尔瓦多",
        en: "El Salvador",
    },
    CountryOption {
        code: "CU",
        zh: "古巴",
        en: "Cuba",
    },
    CountryOption {
        code: "JM",
        zh: "牙买加",
        en: "Jamaica",
    },
    CountryOption {
        code: "DO",
        zh: "多米尼加",
        en: "Dominican Republic",
    },
    CountryOption {
        code: "HT",
        zh: "海地",
        en: "Haiti",
    },
    CountryOption {
        code: "PR",
        zh: "波多黎各",
        en: "Puerto Rico",
    },
    CountryOption {
        code: "BS",
        zh: "巴哈马",
        en: "Bahamas",
    },
    CountryOption {
        code: "TT",
        zh: "特立尼达和多巴哥",
        en: "Trinidad and Tobago",
    },
    CountryOption {
        code: "BB",
        zh: "巴巴多斯",
        en: "Barbados",
    },
    CountryOption {
        code: "GL",
        zh: "格陵兰",
        en: "Greenland",
    },
    // ── 南美洲 ──
    CountryOption {
        code: "CO",
        zh: "哥伦比亚",
        en: "Colombia",
    },
    CountryOption {
        code: "PE",
        zh: "秘鲁",
        en: "Peru",
    },
    CountryOption {
        code: "EC",
        zh: "厄瓜多尔",
        en: "Ecuador",
    },
    CountryOption {
        code: "BR",
        zh: "巴西",
        en: "Brazil",
    },
    CountryOption {
        code: "AR",
        zh: "阿根廷",
        en: "Argentina",
    },
    CountryOption {
        code: "CL",
        zh: "智利",
        en: "Chile",
    },
    CountryOption {
        code: "BO",
        zh: "玻利维亚",
        en: "Bolivia",
    },
    CountryOption {
        code: "VE",
        zh: "委内瑞拉",
        en: "Venezuela",
    },
    CountryOption {
        code: "PY",
        zh: "巴拉圭",
        en: "Paraguay",
    },
    CountryOption {
        code: "UY",
        zh: "乌拉圭",
        en: "Uruguay",
    },
    CountryOption {
        code: "GY",
        zh: "圭亚那",
        en: "Guyana",
    },
    CountryOption {
        code: "SR",
        zh: "苏里南",
        en: "Suriname",
    },
    CountryOption {
        code: "GF",
        zh: "法属圭亚那",
        en: "French Guiana",
    },
    CountryOption {
        code: "FK",
        zh: "福克兰群岛",
        en: "Falkland Islands",
    },
    // ── 非洲 ──
    CountryOption {
        code: "KE",
        zh: "肯尼亚",
        en: "Kenya",
    },
    CountryOption {
        code: "TZ",
        zh: "坦桑尼亚",
        en: "Tanzania",
    },
    CountryOption {
        code: "ZA",
        zh: "南非",
        en: "South Africa",
    },
    CountryOption {
        code: "UG",
        zh: "乌干达",
        en: "Uganda",
    },
    CountryOption {
        code: "ET",
        zh: "埃塞俄比亚",
        en: "Ethiopia",
    },
    CountryOption {
        code: "MG",
        zh: "马达加斯加",
        en: "Madagascar",
    },
    CountryOption {
        code: "NA",
        zh: "纳米比亚",
        en: "Namibia",
    },
    CountryOption {
        code: "BW",
        zh: "博茨瓦纳",
        en: "Botswana",
    },
    CountryOption {
        code: "ZW",
        zh: "津巴布韦",
        en: "Zimbabwe",
    },
    CountryOption {
        code: "ZM",
        zh: "赞比亚",
        en: "Zambia",
    },
    CountryOption {
        code: "MW",
        zh: "马拉维",
        en: "Malawi",
    },
    CountryOption {
        code: "MZ",
        zh: "莫桑比克",
        en: "Mozambique",
    },
    CountryOption {
        code: "RW",
        zh: "卢旺达",
        en: "Rwanda",
    },
    CountryOption {
        code: "BI",
        zh: "布隆迪",
        en: "Burundi",
    },
    CountryOption {
        code: "MA",
        zh: "摩洛哥",
        en: "Morocco",
    },
    CountryOption {
        code: "EG",
        zh: "埃及",
        en: "Egypt",
    },
    CountryOption {
        code: "TN",
        zh: "突尼斯",
        en: "Tunisia",
    },
    CountryOption {
        code: "DZ",
        zh: "阿尔及利亚",
        en: "Algeria",
    },
    CountryOption {
        code: "GH",
        zh: "加纳",
        en: "Ghana",
    },
    CountryOption {
        code: "CM",
        zh: "喀麦隆",
        en: "Cameroon",
    },
    CountryOption {
        code: "NG",
        zh: "尼日利亚",
        en: "Nigeria",
    },
    CountryOption {
        code: "SN",
        zh: "塞内加尔",
        en: "Senegal",
    },
    CountryOption {
        code: "GM",
        zh: "冈比亚",
        en: "Gambia",
    },
    CountryOption {
        code: "CI",
        zh: "科特迪瓦",
        en: "Cote d'Ivoire",
    },
    CountryOption {
        code: "GA",
        zh: "加蓬",
        en: "Gabon",
    },
    CountryOption {
        code: "CG",
        zh: "刚果（布）",
        en: "Republic of the Congo",
    },
    CountryOption {
        code: "CD",
        zh: "刚果（金）",
        en: "DR Congo",
    },
    CountryOption {
        code: "AO",
        zh: "安哥拉",
        en: "Angola",
    },
    CountryOption {
        code: "SD",
        zh: "苏丹",
        en: "Sudan",
    },
    CountryOption {
        code: "SS",
        zh: "南苏丹",
        en: "South Sudan",
    },
    CountryOption {
        code: "SO",
        zh: "索马里",
        en: "Somalia",
    },
    CountryOption {
        code: "DJ",
        zh: "吉布提",
        en: "Djibouti",
    },
    CountryOption {
        code: "ER",
        zh: "厄立特里亚",
        en: "Eritrea",
    },
    CountryOption {
        code: "LY",
        zh: "利比亚",
        en: "Libya",
    },
    CountryOption {
        code: "ML",
        zh: "马里",
        en: "Mali",
    },
    CountryOption {
        code: "NE",
        zh: "尼日尔",
        en: "Niger",
    },
    CountryOption {
        code: "TD",
        zh: "乍得",
        en: "Chad",
    },
    CountryOption {
        code: "BF",
        zh: "布基纳法索",
        en: "Burkina Faso",
    },
    CountryOption {
        code: "BJ",
        zh: "贝宁",
        en: "Benin",
    },
    CountryOption {
        code: "TG",
        zh: "多哥",
        en: "Togo",
    },
    CountryOption {
        code: "GN",
        zh: "几内亚",
        en: "Guinea",
    },
    CountryOption {
        code: "SL",
        zh: "塞拉利昂",
        en: "Sierra Leone",
    },
    CountryOption {
        code: "LR",
        zh: "利比里亚",
        en: "Liberia",
    },
    CountryOption {
        code: "MR",
        zh: "毛里塔尼亚",
        en: "Mauritania",
    },
    CountryOption {
        code: "CV",
        zh: "佛得角",
        en: "Cabo Verde",
    },
    CountryOption {
        code: "MU",
        zh: "毛里求斯",
        en: "Mauritius",
    },
    CountryOption {
        code: "SC",
        zh: "塞舌尔",
        en: "Seychelles",
    },
    CountryOption {
        code: "RE",
        zh: "留尼汪",
        en: "Reunion",
    },
    CountryOption {
        code: "SZ",
        zh: "斯威士兰",
        en: "Eswatini",
    },
    CountryOption {
        code: "LS",
        zh: "莱索托",
        en: "Lesotho",
    },
    CountryOption {
        code: "CF",
        zh: "中非",
        en: "Central African Republic",
    },
    CountryOption {
        code: "GQ",
        zh: "赤道几内亚",
        en: "Equatorial Guinea",
    },
    CountryOption {
        code: "ST",
        zh: "圣多美和普林西比",
        en: "Sao Tome and Principe",
    },
    CountryOption {
        code: "KM",
        zh: "科摩罗",
        en: "Comoros",
    },
];

/// 解析后的识别地区选择。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionSelection {
    /// 全球（不限地区）：无过滤、无地理软先验惩罚
    Global,
    /// 指定国家/地区（ISO 3166-1 alpha-2 大写，如 `"CN"`, `"JP"`, `"US"`）：软先验降权
    Country(String),
    /// 中国省级行政区（如 `"浙江省"`）：硬过滤
    ChinaProvince(String),
}

impl RegionSelection {
    /// 规范化字符串表示（用于幂等短路比较与序列化传参）。
    pub fn canonical_spec(&self) -> String {
        match self {
            RegionSelection::Global => GLOBAL_COUNTRY_CODE.to_string(),
            RegionSelection::Country(code) if code == CHINA_COUNTRY_CODE => String::new(),
            RegionSelection::Country(code) => code.clone(),
            RegionSelection::ChinaProvince(prov) => prov.clone(),
        }
    }
}

/// 判断是否为中国全国（不限省份）的常见别名文案。
fn is_china_national_alias(raw: &str) -> bool {
    matches!(
        raw.trim(),
        "" | "全国" | "中国" | "中国（全国）" | "中国(全国)"
    )
}

/// 将中国 34 个省级行政区的全称或常见简称归一为 [`CHINA_PROVINCES`] 中的标准全称。
///
/// 未匹配任何中国省级行政区（如 `"全国"`、空串或境外地区）时返回 `None`。
pub fn normalize_china_province_name(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "北京市" | "北京" => Some("北京市"),
        "天津市" | "天津" => Some("天津市"),
        "河北省" | "河北" => Some("河北省"),
        "山西省" | "山西" => Some("山西省"),
        "内蒙古自治区" | "内蒙古" | "内蒙" => Some("内蒙古自治区"),
        "辽宁省" | "辽宁" => Some("辽宁省"),
        "吉林省" | "吉林" => Some("吉林省"),
        "黑龙江省" | "黑龙江" => Some("黑龙江省"),
        "上海市" | "上海" => Some("上海市"),
        "江苏省" | "江苏" => Some("江苏省"),
        "浙江省" | "浙江" => Some("浙江省"),
        "安徽省" | "安徽" => Some("安徽省"),
        "福建省" | "福建" => Some("福建省"),
        "江西省" | "江西" => Some("江西省"),
        "山东省" | "山东" => Some("山东省"),
        "河南省" | "河南" => Some("河南省"),
        "湖北省" | "湖北" => Some("湖北省"),
        "湖南省" | "湖南" => Some("湖南省"),
        "广东省" | "广东" => Some("广东省"),
        "广西壮族自治区" | "广西" | "广西省" => Some("广西壮族自治区"),
        "海南省" | "海南" => Some("海南省"),
        "重庆市" | "重庆" => Some("重庆市"),
        "四川省" | "四川" => Some("四川省"),
        "贵州省" | "贵州" => Some("贵州省"),
        "云南省" | "云南" => Some("云南省"),
        "西藏自治区" | "西藏" | "西藏省" => Some("西藏自治区"),
        "陕西省" | "陕西" => Some("陕西省"),
        "甘肃省" | "甘肃" => Some("甘肃省"),
        "青海省" | "青海" => Some("青海省"),
        "宁夏回族自治区" | "宁夏" | "宁夏省" => Some("宁夏回族自治区"),
        "新疆维吾尔自治区" | "新疆" | "新疆省" => Some("新疆维吾尔自治区"),
        "台湾省" | "台湾" | "中国台湾" => Some("台湾省"),
        "香港特别行政区" | "香港" | "中国香港" => Some("香港特别行政区"),
        "澳门特别行政区" | "澳门" | "中国澳门" => Some("澳门特别行政区"),
        _ => None,
    }
}

/// 将 `set_region` / 配置编码字符串解析为结构化 [`RegionSelection`]。
///
/// 规则：
/// - `""` / `"全国"` / `"中国"` / `"中国（全国）"` → `Country("CN")`（中国全国，兼容历史默认）
/// - `"GLOBAL"`（忽略大小写）→ `Global`
/// - `"CN"`（忽略大小写）→ `Country("CN")`
/// - `"CN:<省名>"` → 非空取归一后的 `ChinaProvince(<规范省名>)`，空或 `"全国"` 则 `Country("CN")`
/// - 2 位 ASCII 字母（如 `"JP"`, `"us"`）→ `Country(<大写>)`
/// - 中国省份全称或简称（如 `"江西"` / `"江西省"`）→ `ChinaProvince(<规范全称>)`
/// - 其余非空串 → `ChinaProvince(<原串>)`
pub fn parse_region_spec(spec: &str) -> RegionSelection {
    let trimmed = spec.trim();
    if is_china_national_alias(trimmed) {
        return RegionSelection::Country(CHINA_COUNTRY_CODE.to_string());
    }
    if trimmed.eq_ignore_ascii_case(GLOBAL_COUNTRY_CODE) {
        return RegionSelection::Global;
    }
    if trimmed.eq_ignore_ascii_case(CHINA_COUNTRY_CODE) {
        return RegionSelection::Country(CHINA_COUNTRY_CODE.to_string());
    }
    if let Some(rest) = trimmed
        .strip_prefix("CN:")
        .or_else(|| trimmed.strip_prefix("cn:"))
    {
        let prov = rest.trim();
        return if is_china_national_alias(prov) {
            RegionSelection::Country(CHINA_COUNTRY_CODE.to_string())
        } else if let Some(canonical) = normalize_china_province_name(prov) {
            RegionSelection::ChinaProvince(canonical.to_string())
        } else {
            RegionSelection::ChinaProvince(prov.to_string())
        };
    }
    if trimmed.len() == 2 && trimmed.bytes().all(|b| b.is_ascii_alphabetic()) {
        return RegionSelection::Country(trimmed.to_ascii_uppercase());
    }
    if let Some(canonical) = normalize_china_province_name(trimmed) {
        return RegionSelection::ChinaProvince(canonical.to_string());
    }
    RegionSelection::ChinaProvince(trimmed.to_string())
}

/// 将两级配置 `(country, province)` 合成传给 `Recognizer::set_region` 的地区编码串。
pub fn format_region_spec(country: &str, province: &str) -> String {
    let c_raw = country.trim();
    let c = c_raw.to_ascii_uppercase();
    if c == GLOBAL_COUNTRY_CODE {
        return GLOBAL_COUNTRY_CODE.to_string();
    }
    if is_china_national_alias(c_raw) || c == CHINA_COUNTRY_CODE {
        let p = province.trim();
        return if is_china_national_alias(p) {
            String::new()
        } else if let Some(canonical) = normalize_china_province_name(p) {
            canonical.to_string()
        } else {
            p.to_string()
        };
    }
    c
}

/// 国家代码 → 中文展示名（未知代码原样返回）。
pub fn country_display_name(code: &str) -> String {
    let upper = code.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return "中国".to_string();
    }
    COUNTRY_OPTIONS
        .iter()
        .find(|o| o.code == upper)
        .map(|o| o.zh.to_string())
        .unwrap_or(upper)
}

/// 两级地区的人类可读短标签（用于状态栏芯片与提示文案）。
///
/// - `("GLOBAL", _)` → `"全球"`
/// - `("CN", "")` / `("CN", "全国")` → `"中国（全国）"`
/// - `("CN", "浙江")` / `("CN", "浙江省")` → `"浙江省"`
/// - `("JP", _)` → `"日本"`
pub fn format_region_display(country: &str, province: &str) -> String {
    let c_raw = country.trim();
    let c = c_raw.to_ascii_uppercase();
    if c == GLOBAL_COUNTRY_CODE {
        return "全球".to_string();
    }
    if is_china_national_alias(c_raw) || c == CHINA_COUNTRY_CODE {
        let p = province.trim();
        return if is_china_national_alias(p) {
            "中国（全国）".to_string()
        } else if let Some(canonical) = normalize_china_province_name(p) {
            canonical.to_string()
        } else {
            p.to_string()
        };
    }
    country_display_name(&c)
}

/// 判断是否应按中国默认（全国）隐藏状态栏地区芯片：
/// 仅「中国（全国）」作为默认基线不占状态栏；全球、具体省份或其他国家均显示芯片。
pub fn is_default_china_national(country: &str, province: &str) -> bool {
    let c_raw = country.trim();
    let c = c_raw.to_ascii_uppercase();
    (is_china_national_alias(c_raw) || c == CHINA_COUNTRY_CODE) && is_china_national_alias(province)
}

/// 使用同物异名表合并省级鸟种分布索引，并将合并后的省份计数回填到所有等价学名下，
/// 使得既有精确键查表调用方也能自动获得新旧学名双向对齐保护。
pub fn normalize_bird_regions_index(
    raw: HashMap<String, HashMap<String, u32>>,
    table: &TaxonSynonymTable,
) -> HashMap<String, HashMap<String, u32>> {
    let mut merged_by_canonical: HashMap<String, HashMap<String, u32>> =
        HashMap::with_capacity(raw.len());
    for (latin, provs) in raw {
        let canonical = table.canonical_name(&latin);
        if canonical.is_empty() {
            continue;
        }
        let target = merged_by_canonical.entry(canonical).or_default();
        for (prov, count) in provs {
            let prov_trimmed = prov.trim();
            if prov_trimmed.is_empty() {
                continue;
            }
            let prov_canonical =
                normalize_china_province_name(prov_trimmed).unwrap_or(prov_trimmed);
            let entry = target.entry(prov_canonical.to_string()).or_insert(0);
            *entry = entry.saturating_add(count);
        }
    }

    let mut expanded = HashMap::with_capacity(merged_by_canonical.len());
    for (canonical, provs) in merged_by_canonical {
        for alias in table.synonyms_of(&canonical) {
            expanded.insert(alias, provs.clone());
        }
    }
    expanded
}

/// 使用同物异名表合并全球各国鸟种分布索引，并将国家并集回填到所有等价学名下。
pub fn normalize_bird_countries_index(
    raw: HashMap<String, HashSet<String>>,
    table: &TaxonSynonymTable,
) -> HashMap<String, HashSet<String>> {
    let mut merged_by_canonical: HashMap<String, HashSet<String>> =
        HashMap::with_capacity(raw.len());
    for (latin, codes) in raw {
        let canonical = table.canonical_name(&latin);
        if canonical.is_empty() {
            continue;
        }
        let target = merged_by_canonical.entry(canonical).or_default();
        for code in codes {
            let norm_code = code.trim().to_ascii_uppercase();
            if !norm_code.is_empty() {
                target.insert(norm_code);
            }
        }
    }

    let mut expanded = HashMap::with_capacity(merged_by_canonical.len());
    for (canonical, codes) in merged_by_canonical {
        if codes.is_empty() {
            continue;
        }
        for alias in table.synonyms_of(&canonical) {
            expanded.insert(alias, codes.clone());
        }
    }
    expanded
}

/// 按同物异名归一查询某鸟种在目标省份的观测记录总数（使用内置同物异名表）。
///
/// - 返回 `None`：该物种及其所有同物异名均未出现在 `bird_regions` 中（数据盲区，省级过滤应放行）；
/// - 返回 `Some(count)`：合并所有命中同物异名条目后在目标省的记录数之和。
pub fn lookup_province_records(
    bird_regions: &HashMap<String, HashMap<String, u32>>,
    scientific_name: &str,
    province: &str,
) -> Option<u32> {
    lookup_province_records_with_table(
        bird_regions,
        scientific_name,
        province,
        default_bird_synonym_table(),
    )
}

/// 使用自定义 [`TaxonSynonymTable`] 按同物异名归一查询目标省份观测记录总数。
pub fn lookup_province_records_with_table(
    bird_regions: &HashMap<String, HashMap<String, u32>>,
    scientific_name: &str,
    province: &str,
    table: &TaxonSynonymTable,
) -> Option<u32> {
    let prov_raw = province.trim();
    if is_china_national_alias(prov_raw) {
        return None;
    }
    let prov = normalize_china_province_name(prov_raw).unwrap_or(prov_raw);
    let mut candidates = table.synonyms_of(scientific_name);
    let raw_trimmed = scientific_name.trim();
    if !raw_trimmed.is_empty() && !candidates.iter().any(|c| c == raw_trimmed) {
        candidates.push(raw_trimmed.to_string());
    }

    let mut found_any = false;
    let mut total = 0u32;
    for key in candidates {
        if let Some(prov_map) = bird_regions.get(&key) {
            found_any = true;
            total = total.saturating_add(prov_map.get(prov).copied().unwrap_or(0));
        }
    }
    found_any.then_some(total)
}

/// 判断鸟种在目标中国省份的省级地理先验中是否放行（使用内置同物异名表）。
///
/// 规则：
/// - 联合检索 `scientific_name`、`region_key` 及其全部双向同物异名；
/// - 生产全量分布表（`bird_regions.len() >= 500`）下，无任何中国省级分布记录的物种严格拦截（`false`），
///   防止磁盘旧插件映射表中误标 `in_china: true` 的境外异域鸟获得 34 省免死金牌；
///   小型单测合成表（`bird_regions.len() < 500`）保留未收录条目放行（`true`）；
/// - 只要任一别名在目标省有 `>= 1` 条记录 → 返回 `true`；
/// - 已知有中国分布记录但目标省在所有别名下均为 0 → 返回 `false`。
pub fn is_species_allowed_in_province(
    bird_regions: &HashMap<String, HashMap<String, u32>>,
    scientific_name: &str,
    region_key: Option<&str>,
    province: &str,
) -> bool {
    is_species_allowed_in_province_with_table(
        bird_regions,
        scientific_name,
        region_key,
        province,
        default_bird_synonym_table(),
    )
}

/// 使用自定义 [`TaxonSynonymTable`] 判断鸟种在目标中国省份的省级地理先验中是否放行。
pub fn is_species_allowed_in_province_with_table(
    bird_regions: &HashMap<String, HashMap<String, u32>>,
    scientific_name: &str,
    region_key: Option<&str>,
    province: &str,
    table: &TaxonSynonymTable,
) -> bool {
    let prov_raw = province.trim();
    if is_china_national_alias(prov_raw) || bird_regions.is_empty() {
        return true;
    }
    let prov = normalize_china_province_name(prov_raw).unwrap_or(prov_raw);
    let mut seen_keys = HashSet::new();
    let mut lookup_keys = Vec::new();
    for raw in std::iter::once(scientific_name).chain(region_key) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        for alias in table.synonyms_of(trimmed) {
            if seen_keys.insert(alias.clone()) {
                lookup_keys.push(alias);
            }
        }
        if seen_keys.insert(trimmed.to_string()) {
            lookup_keys.push(trimmed.to_string());
        }
    }

    let mut found_any = false;
    let mut total = 0u32;
    for key in lookup_keys {
        if let Some(prov_map) = bird_regions.get(&key) {
            found_any = true;
            total = total.saturating_add(prov_map.get(prov).copied().unwrap_or(0));
        }
    }
    if !found_any {
        return bird_regions.len() < 500;
    }
    total >= 1
}

/// 按同物异名归一查询鸟种在目标国家是否有分布记录（使用内置同物异名表）。
///
/// - 返回 `None`：数据盲区（物种及其同物异名均未收录于 `bird_countries`）；
/// - 返回 `Some(true)`：至少一个等价学名在目标国家有分布；
/// - 返回 `Some(false)`：已知物种在目标国家无分布（软先验可降权）。
pub fn is_species_in_country(
    bird_countries: &HashMap<String, HashSet<String>>,
    scientific_name: &str,
    region_key: Option<&str>,
    country_code: &str,
) -> Option<bool> {
    is_species_in_country_with_table(
        bird_countries,
        scientific_name,
        region_key,
        country_code,
        default_bird_synonym_table(),
    )
}

/// 使用自定义 [`TaxonSynonymTable`] 查询鸟种在目标国家是否有分布记录。
pub fn is_species_in_country_with_table(
    bird_countries: &HashMap<String, HashSet<String>>,
    scientific_name: &str,
    region_key: Option<&str>,
    country_code: &str,
    table: &TaxonSynonymTable,
) -> Option<bool> {
    let code = country_code.trim().to_ascii_uppercase();
    if code.is_empty() || bird_countries.is_empty() {
        return None;
    }
    let mut seen_keys = HashSet::new();
    let mut lookup_keys = Vec::new();
    for raw in std::iter::once(scientific_name).chain(region_key) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        for alias in table.synonyms_of(trimmed) {
            if seen_keys.insert(alias.clone()) {
                lookup_keys.push(alias);
            }
        }
        if seen_keys.insert(trimmed.to_string()) {
            lookup_keys.push(trimmed.to_string());
        }
    }

    let mut found_any = false;
    for key in lookup_keys {
        if let Some(countries) = bird_countries.get(&key) {
            found_any = true;
            if countries.contains(&code) {
                return Some(true);
            }
        }
    }
    found_any.then_some(false)
}

/// 从 `taxon_dir/bird_regions.json` 加载并做同物异名归一化的中国省级鸟种分布表。
pub fn load_bird_regions(taxon_dir: &Path) -> HashMap<String, HashMap<String, u32>> {
    load_bird_regions_from_file(&taxon_dir.join(BIRD_REGIONS_JSON))
}

/// 从指定 `bird_regions.json` 文件加载中国省级鸟种分布表（自动做同物异名双向合并展开）。
pub fn load_bird_regions_from_file(path: &Path) -> HashMap<String, HashMap<String, u32>> {
    let Ok(bytes) = std::fs::read(path) else {
        tracing::info!(
            "未找到中国省级鸟种分布数据 {}，省级过滤将关闭",
            path.display()
        );
        return HashMap::new();
    };
    match serde_json::from_slice::<HashMap<String, HashMap<String, u32>>>(&bytes) {
        Ok(raw) => {
            let raw_count = raw.len();
            let normalized = normalize_bird_regions_index(raw, default_bird_synonym_table());
            tracing::info!(
                "已加载中国省级鸟种分布数据：{} 种（同物异名归一展开后 {} 键，{}）",
                raw_count,
                normalized.len(),
                path.display()
            );
            normalized
        }
        Err(e) => {
            tracing::warn!("解析 {} 失败，省级过滤关闭: {e}", path.display());
            HashMap::new()
        }
    }
}

#[derive(Deserialize)]
struct RawBirdCountries {
    #[serde(default)]
    species: HashMap<String, Vec<String>>,
}

/// 从 `taxon_dir/bird_countries.json` 加载全球各国鸟种分布表（`latin -> Set<ISO2>`，含同物异名归一）。
///
/// 文件缺失或损坏时打日志并返回空表，不阻断识别器加载。
pub fn load_bird_countries(taxon_dir: &Path) -> HashMap<String, HashSet<String>> {
    load_bird_countries_from_file(&taxon_dir.join(BIRD_COUNTRIES_JSON))
}

/// 从指定 `bird_countries.json` 文件路径加载全球各国鸟种分布表（自动做同物异名双向合并展开）。
pub fn load_bird_countries_from_file(path: &Path) -> HashMap<String, HashSet<String>> {
    let Ok(text) = std::fs::read_to_string(path) else {
        tracing::info!(
            "未找到全球国家鸟种分布数据 {}，国家级软先验将退回基础模式",
            path.display()
        );
        return HashMap::new();
    };
    match serde_json::from_str::<RawBirdCountries>(&text) {
        Ok(raw) => {
            let mut parsed = HashMap::with_capacity(raw.species.len());
            for (latin, codes) in raw.species {
                let set: HashSet<String> = codes
                    .into_iter()
                    .map(|c| c.trim().to_ascii_uppercase())
                    .filter(|c| !c.is_empty())
                    .collect();
                if !set.is_empty() {
                    parsed.insert(latin, set);
                }
            }
            let raw_count = parsed.len();
            let out = normalize_bird_countries_index(parsed, default_bird_synonym_table());
            tracing::info!(
                "已加载全球国家鸟种分布数据：{} 种鸟（同物异名归一展开后 {} 键，{}）",
                raw_count,
                out.len(),
                path.display()
            );
            out
        }
        Err(e) => {
            tracing::warn!("解析 {} 失败，将忽略国家级分布数据: {e}", path.display());
            HashMap::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_region_spec_variants() {
        assert_eq!(parse_region_spec(""), RegionSelection::Country("CN".into()));
        assert_eq!(
            parse_region_spec("  "),
            RegionSelection::Country("CN".into())
        );
        assert_eq!(
            parse_region_spec("CN"),
            RegionSelection::Country("CN".into())
        );
        assert_eq!(
            parse_region_spec("cn"),
            RegionSelection::Country("CN".into())
        );
        assert_eq!(parse_region_spec("GLOBAL"), RegionSelection::Global);
        assert_eq!(parse_region_spec("global"), RegionSelection::Global);
        assert_eq!(
            parse_region_spec("jp"),
            RegionSelection::Country("JP".into())
        );
        assert_eq!(
            parse_region_spec("US"),
            RegionSelection::Country("US".into())
        );
        assert_eq!(
            parse_region_spec("浙江省"),
            RegionSelection::ChinaProvince("浙江省".into())
        );
        assert_eq!(
            parse_region_spec("CN:浙江省"),
            RegionSelection::ChinaProvince("浙江省".into())
        );
        assert_eq!(
            parse_region_spec("CN:"),
            RegionSelection::Country("CN".into())
        );
    }

    #[test]
    fn test_format_region_spec_and_display() {
        assert_eq!(format_region_spec("CN", ""), "");
        assert_eq!(format_region_spec("CN", "浙江省"), "浙江省");
        assert_eq!(format_region_spec("GLOBAL", "浙江省"), "GLOBAL");
        assert_eq!(format_region_spec("jp", "浙江省"), "JP");

        assert_eq!(format_region_display("CN", ""), "中国（全国）");
        assert_eq!(format_region_display("CN", "浙江省"), "浙江省");
        assert_eq!(format_region_display("GLOBAL", ""), "全球");
        assert_eq!(format_region_display("JP", ""), "日本");

        assert!(is_default_china_national("CN", ""));
        assert!(!is_default_china_national("CN", "浙江省"));
        assert!(!is_default_china_national("GLOBAL", ""));
        assert!(!is_default_china_national("JP", ""));
    }

    #[test]
    fn test_country_options_unique_codes() {
        let mut seen = HashSet::new();
        for opt in COUNTRY_OPTIONS {
            assert!(seen.insert(opt.code), "重复的国家代码: {}", opt.code);
            assert!(!opt.zh.is_empty());
            assert!(!opt.en.is_empty());
        }
        assert!(seen.contains("CN"));
        assert!(seen.contains("GLOBAL"));
        assert!(seen.contains("JP"));
        assert!(seen.contains("US"));
    }

    #[test]
    fn test_builtin_synonym_table_covers_key_renames_bidirectionally() {
        // 金眶鸻：Charadrius dubius <-> Thinornis dubius
        assert!(are_bird_scientific_names_synonymous(
            "Charadrius dubius",
            "Thinornis dubius"
        ));
        assert_eq!(
            canonical_bird_scientific_name("charadrius  DUBIUS"),
            "Thinornis dubius"
        );
        assert_eq!(
            canonical_bird_scientific_name("Thinornis dubius"),
            "Thinornis dubius"
        );

        // 蒙古沙鸻：Anarhynchus mongolus <-> Charadrius mongolus
        assert!(are_bird_scientific_names_synonymous(
            "Anarhynchus mongolus",
            "Charadrius mongolus"
        ));
        assert_eq!(
            canonical_bird_scientific_name("Charadrius mongolus"),
            "Anarhynchus mongolus"
        );

        // 黄腹山雀：Periparus venustulus <-> Pardaliparus venustulus <-> Parus venustulus
        assert!(are_bird_scientific_names_synonymous(
            "Periparus venustulus",
            "Pardaliparus venustulus"
        ));
        assert!(are_bird_scientific_names_synonymous(
            "Parus venustulus",
            "Pardaliparus venustulus"
        ));
        assert_eq!(
            canonical_bird_scientific_name("Periparus venustulus"),
            "Pardaliparus venustulus"
        );

        // 非同物异名返回 false
        assert!(!are_bird_scientific_names_synonymous(
            "Thinornis dubius",
            "Anarhynchus mongolus"
        ));
    }

    #[test]
    fn test_synonym_table_is_extensible_and_merges_transitive_groups() {
        let mut table = TaxonSynonymTable::builtin();
        table.register_pair("Oldus birdus", "Newus birdus");
        table.register_pair("Newus birdus", "Latestus birdus");

        assert!(table.are_synonyms("Oldus birdus", "Latestus birdus"));
        let aliases = table.synonyms_of("Latestus birdus");
        assert!(aliases.contains(&"Oldus birdus".to_string()));
        assert!(aliases.contains(&"Newus birdus".to_string()));
        assert!(aliases.contains(&"Latestus birdus".to_string()));
    }

    #[test]
    fn test_provincial_filter_normalizes_old_and_new_scientific_names() {
        // 模拟名录里既有新版学名、也有旧版学名，甚至出现新旧名分摊记录的场景
        let mut raw: HashMap<String, HashMap<String, u32>> = HashMap::new();
        // 金眶鸻：名录只存了旧名 Charadrius dubius 在浙江省有 320 条记录
        raw.insert(
            "Charadrius dubius".into(),
            HashMap::from([("浙江省".into(), 320)]),
        );
        // 黄腹山雀：名录存了新名 Pardaliparus venustulus 在江苏省有 85 条记录，浙江省无记录
        raw.insert(
            "Pardaliparus venustulus".into(),
            HashMap::from([("江苏省".into(), 85)]),
        );
        // 蒙古沙鸻：旧名在福建省 120 条，新名仅在广东省 5 条（部分迁移）
        raw.insert(
            "Charadrius mongolus".into(),
            HashMap::from([("福建省".into(), 120)]),
        );
        raw.insert(
            "Anarhynchus mongolus".into(),
            HashMap::from([("广东省".into(), 5)]),
        );

        // 1. 直接查原始表（未预展开）：查询新学名 Thinornis dubius 必须命中旧学名记录，不误杀浙江本地常见鸟
        assert_eq!(
            lookup_province_records(&raw, "Thinornis dubius", "浙江省"),
            Some(320)
        );
        assert!(is_species_allowed_in_province(
            &raw,
            "Thinornis dubius",
            None,
            "浙江省"
        ));

        // 2. 模型输出旧名 Periparus venustulus：在江苏省放行，在无记录的浙江省正常过滤
        assert!(is_species_allowed_in_province(
            &raw,
            "Periparus venustulus",
            None,
            "江苏省"
        ));
        assert!(!is_species_allowed_in_province(
            &raw,
            "Periparus venustulus",
            None,
            "浙江省"
        ));

        // 3. 部分迁移合并：查询新名 Anarhynchus mongolus 在福建省不会因新名下 0 记录被误杀
        assert_eq!(
            lookup_province_records(&raw, "Anarhynchus mongolus", "福建省"),
            Some(120)
        );
        assert!(is_species_allowed_in_province(
            &raw,
            "Anarhynchus mongolus",
            None,
            "福建省"
        ));

        // 4. 索引预展开后，直接 HashMap::get 也能双向命中（兼容旧精确查表调用方）
        let normalized = normalize_bird_regions_index(raw, default_bird_synonym_table());
        assert_eq!(
            normalized
                .get("Thinornis dubius")
                .and_then(|m| m.get("浙江省"))
                .copied(),
            Some(320)
        );
        assert_eq!(
            normalized
                .get("Periparus venustulus")
                .and_then(|m| m.get("江苏省"))
                .copied(),
            Some(85)
        );
        assert_eq!(
            normalized
                .get("Anarhynchus mongolus")
                .and_then(|m| m.get("福建省"))
                .copied(),
            Some(120)
        );

        // 5. 数据盲区（未出现在表中的鸟种）：必须放行，不能误杀
        assert_eq!(
            lookup_province_records(&normalized, "Pitta nympha", "浙江省"),
            None
        );
        assert!(is_species_allowed_in_province(
            &normalized,
            "Pitta nympha",
            None,
            "浙江省"
        ));
    }

    #[test]
    fn test_load_bird_regions_and_countries_files_expand_synonyms() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(
            dir.path().join(BIRD_REGIONS_JSON),
            r#"{"Charadrius dubius":{"浙江省":42}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join(BIRD_COUNTRIES_JSON),
            r#"{"species":{"Periparus venustulus":["CN","JP"]}}"#,
        )
        .unwrap();

        let regions = load_bird_regions(dir.path());
        assert_eq!(
            regions
                .get("Thinornis dubius")
                .and_then(|m| m.get("浙江省"))
                .copied(),
            Some(42)
        );
        assert_eq!(
            regions
                .get("Charadrius dubius")
                .and_then(|m| m.get("浙江省"))
                .copied(),
            Some(42)
        );

        let countries = load_bird_countries(dir.path());
        assert_eq!(
            is_species_in_country(&countries, "Pardaliparus venustulus", None, "CN"),
            Some(true)
        );
        assert_eq!(
            is_species_in_country(&countries, "Pardaliparus venustulus", None, "US"),
            Some(false)
        );
        assert_eq!(
            is_species_in_country(&countries, "Unknownus species", None, "CN"),
            None
        );
    }

    #[test]
    fn test_normalize_china_province_short_names_and_national_aliases() {
        for &canonical in CHINA_PROVINCES {
            assert_eq!(normalize_china_province_name(canonical), Some(canonical));
        }
        let cases = [
            ("江西", "江西省"),
            (" 江西 ", "江西省"),
            ("内蒙", "内蒙古自治区"),
            ("内蒙古", "内蒙古自治区"),
            ("广西", "广西壮族自治区"),
            ("新疆", "新疆维吾尔自治区"),
            ("宁夏", "宁夏回族自治区"),
            ("西藏", "西藏自治区"),
            ("台湾", "台湾省"),
            ("香港", "香港特别行政区"),
            ("澳门", "澳门特别行政区"),
            ("北京", "北京市"),
            ("天津", "天津市"),
            ("上海", "上海市"),
            ("重庆", "重庆市"),
            ("黑龙江", "黑龙江省"),
            ("河北", "河北省"),
            ("山西", "山西省"),
            ("辽宁", "辽宁省"),
            ("吉林", "吉林省"),
            ("江苏", "江苏省"),
            ("浙江", "浙江省"),
            ("安徽", "安徽省"),
            ("福建", "福建省"),
            ("山东", "山东省"),
            ("河南", "河南省"),
            ("湖北", "湖北省"),
            ("湖南", "湖南省"),
            ("广东", "广东省"),
            ("海南", "海南省"),
            ("四川", "四川省"),
            ("贵州", "贵州省"),
            ("云南", "云南省"),
            ("陕西", "陕西省"),
            ("甘肃", "甘肃省"),
            ("青海", "青海省"),
        ];
        for (short, canonical) in cases {
            assert_eq!(
                normalize_china_province_name(short),
                Some(canonical),
                "short={short}"
            );
            assert_eq!(
                parse_region_spec(short),
                RegionSelection::ChinaProvince(canonical.to_string()),
                "parse_region_spec({short})"
            );
            assert_eq!(
                parse_region_spec(&format!("CN:{short}")),
                RegionSelection::ChinaProvince(canonical.to_string()),
                "parse_region_spec(CN:{short})"
            );
            assert_eq!(format_region_spec("CN", short), canonical);
            assert_eq!(format_region_display("CN", short), canonical);
        }

        for national in ["", "全国", "中国", "中国（全国）", "CN:全国", "CN:中国"] {
            assert_eq!(
                parse_region_spec(national),
                RegionSelection::Country("CN".into()),
                "national={national}"
            );
        }
        assert_eq!(normalize_china_province_name("全国"), None);
        assert_eq!(format_region_spec("CN", "全国"), "");
        assert_eq!(format_region_spec("CN", "中国（全国）"), "");
        assert_eq!(format_region_display("CN", "全国"), "中国（全国）");
        assert!(is_default_china_national("CN", "全国"));
    }

    #[test]
    fn test_new_synonym_groups_cover_lapwings_and_split_genera() {
        let pairs = [
            ("Vanellus gregarius", "Chettusia gregaria"),
            ("Vanellus leucurus", "Chettusia leucura"),
            ("Botaurus minutus", "Ixobrychus minutus"),
            ("Urile urile", "Phalacrocorax urile"),
            ("Pachyglossa agilis", "Dicaeum agile"),
            ("Chloropsis moluccensis", "Chloropsis cochinchinensis"),
            ("Cinnyris ornatus", "Cinnyris jugularis"),
            ("Hirundo javanica", "Hirundo tahitica"),
            ("Ramphiculus leclancheri", "Ptilinopus leclancheri"),
            ("Curruca crassirostris", "Sylvia crassirostris"),
            ("Argya gularis", "Turdoides gularis"),
            ("Argya striata", "Turdoides striata"),
            ("Microtarsus melanocephalos", "Brachypodius melanocephalos"),
            ("Microtarsus melanocephalos", "Pycnonotus melanocephalos"),
        ];
        for (a, b) in pairs {
            assert!(
                are_bird_scientific_names_synonymous(a, b),
                "{a} <-> {b} should be synonymous"
            );
        }
    }

    #[test]
    fn test_real_bird_regions_blocks_vagrants_and_exotics_in_jiangxi() {
        let taxon_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/taxon");
        let regions = load_bird_regions(&taxon_dir);
        assert!(
            regions.len() >= 500,
            "expected production bird_regions.json (>= 500 keys), got {}",
            regions.len()
        );

        for prov in ["江西", "江西省"] {
            // 江西真实分布麦鸡：凤头麦鸡、灰头麦鸡必须放行
            assert!(
                is_species_allowed_in_province(&regions, "Vanellus vanellus", None, prov),
                "凤头麦鸡应在 {prov} 放行"
            );
            assert!(
                is_species_allowed_in_province(&regions, "Vanellus cinereus", None, prov),
                "灰头麦鸡应在 {prov} 放行"
            );

            // 非江西分布麦鸡与异域鸟（含同物异名旧学名）：必须严格拦截
            for blocked in [
                "Vanellus gregarius",
                "Chettusia gregaria",
                "Vanellus leucurus",
                "Chettusia leucura",
                "Vanellus indicus",
                "Vanellus duvaucelii",
                "Oxyura ferruginea",
                "Urocissa caerulea",
                "Regulus goodfellowi",
            ] {
                assert!(
                    !is_species_allowed_in_province(&regions, blocked, None, prov),
                    "{blocked} 必须在 {prov} 被省级硬过滤拦截"
                );
            }
        }

        // 黄颊麦鸡在新疆放行
        assert!(is_species_allowed_in_province(
            &regions,
            "Vanellus gregarius",
            None,
            "新疆"
        ));
        assert!(is_species_allowed_in_province(
            &regions,
            "Chettusia gregaria",
            None,
            "新疆维吾尔自治区"
        ));

        // 台湾特有鸟种在台湾放行、在江西拦截
        for tw_species in ["Urocissa caerulea", "Regulus goodfellowi"] {
            assert!(is_species_allowed_in_province(
                &regions, tw_species, None, "台湾"
            ));
            assert!(is_species_allowed_in_province(
                &regions,
                tw_species,
                None,
                "台湾省"
            ));
        }
    }
}
