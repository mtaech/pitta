package cn.cyber_nest.pica.core.database.seed

import android.content.Context
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import org.json.JSONArray

object BirdSeedData {

    /**
     * 从 assets/zheng4_birds.json 中加载完整的郑光美第四版中国鸟类名录 (共1508种)
     */
    fun loadZheng4BirdsFromAssets(context: Context): List<BirdSpeciesEntity> {
        val list = mutableListOf<BirdSpeciesEntity>()
        try {
            context.assets.open("zheng4_birds.json").bufferedReader().use { reader ->
                val jsonString = reader.readText()
                val jsonArray = JSONArray(jsonString)
                for (i in 0 until jsonArray.length()) {
                    val obj = jsonArray.getJSONObject(i)
                    list.add(
                        BirdSpeciesEntity(
                            id = obj.getInt("id"),
                            chineseName = obj.getString("chineseName"),
                            pinyin = obj.getString("pinyin"),
                            pinyinAbbr = obj.getString("pinyinAbbr"),
                            scientificName = obj.getString("scientificName"),
                            englishName = obj.getString("englishName"),
                            orderName = obj.getString("orderName"),
                            familyName = obj.getString("familyName"),
                            genusName = obj.getString("genusName"),
                            protectionLevel = obj.getString("protectionLevel"),
                            iucnStatus = obj.getString("iucnStatus"),
                            habit = obj.getString("habit"),
                            description = obj.getString("description")
                        )
                    )
                }
            }
        } catch (e: Exception) {
            e.printStackTrace()
            return commonBirds
        }
        return if (list.isNotEmpty()) list else commonBirds
    }

    val commonBirds: List<BirdSpeciesEntity> = listOf(
        BirdSpeciesEntity(
            id = 1,
            chineseName = "喜鹊",
            pinyin = "xique",
            pinyinAbbr = "xq",
            scientificName = "Pica serica",
            englishName = "Oriental Magpie",
            orderName = "雀形目",
            familyName = "鸦科",
            genusName = "鹊属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，适应性极强，常见于城市公园、农田与林缘",
            description = "体长约45厘米。头、颈、背部及尾羽纯黑带有蓝绿色金属光泽，肩羽及腹部纯白。鸣声嘈杂响亮。"
        ),
        BirdSpeciesEntity(
            id = 2,
            chineseName = "灰喜鹊",
            pinyin = "huixique",
            pinyinAbbr = "hxq",
            scientificName = "Cyanopica cyanus",
            englishName = "Azure-winged Magpie",
            orderName = "雀形目",
            familyName = "鸦科",
            genusName = "灰喜鹊属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，常成群活动，栖息于阔叶林、针阔混交林及城市绿地",
            description = "体长约35厘米。顶冠与枕部纯黑有光泽，喉部白色，背部淡灰褐色，双翼与长尾呈明亮天蓝色。"
        ),
        BirdSpeciesEntity(
            id = 3,
            chineseName = "白头鹎",
            pinyin = "baitoubei",
            pinyinAbbr = "btb",
            scientificName = "Pycnonotus sinensis",
            englishName = "Light-vented Bulbul",
            orderName = "雀形目",
            familyName = "鹎科",
            genusName = "鹎属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，城市“四大金刚”之一，喜食浆果、昆虫，生性活泼",
            description = "额至头顶纯黑，枕部具宽大白色横带枕斑，形似白头翁。背部橄榄绿色，腹部淡白。鸣声清脆多变。"
        ),
        BirdSpeciesEntity(
            id = 4,
            chineseName = "乌鸫",
            pinyin = "wudong",
            pinyinAbbr = "wd",
            scientificName = "Turdus mandarinus",
            englishName = "Chinese Blackbird",
            orderName = "雀形目",
            familyName = "鸫科",
            genusName = "鸫属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，擅长模仿各种鸟鸣及环境声音，被称为“百舌鸟”",
            description = "雄鸟通体纯黑色，眼周具鲜黄色眼圈，喙呈亮黄色。雌鸟体羽深黑褐色。常在草坪翻找蚯蚓与昆虫。"
        ),
        BirdSpeciesEntity(
            id = 5,
            chineseName = "麻雀",
            pinyin = "maque",
            pinyinAbbr = "mq",
            scientificName = "Passer montanus",
            englishName = "Eurasian Tree Sparrow",
            orderName = "雀形目",
            familyName = "雀科",
            genusName = "麻雀属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，极度依附人类聚落，常见于居民区、农田与公园",
            description = "体长约14厘米。顶冠红栗色，白色脸颊上有显著黑色耳斑。背部具黑褐色纵纹，喉部有一小块黑斑。"
        ),
        BirdSpeciesEntity(
            id = 6,
            chineseName = "珠颈斑鸠",
            pinyin = "zhujingbanjiu",
            pinyinAbbr = "zjbji",
            scientificName = "Spilopelia chinensis",
            englishName = "Spotted Dove",
            orderName = "鸽形目",
            familyName = "鸠鸽科",
            genusName = "副斑鸠属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，城市绿化带与林荫道最常见的鸽类，常在地面慢步行走觅食",
            description = "体长约30厘米。颈侧至后颈具宽阔黑色羽块并密布白色斑点（似戴珍珠项链）。背粉褐色，叫声咕咕沉稳。"
        ),
        BirdSpeciesEntity(
            id = 7,
            chineseName = "白鹡鸰",
            pinyin = "baijiling",
            pinyinAbbr = "bjl",
            scientificName = "Motacilla alba",
            englishName = "White Wagtail",
            orderName = "雀形目",
            familyName = "鹡鸰科",
            genusName = "鹡鸰属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟或夏候鸟，喜滨水湿地、河畔石滩与城市广场，尾羽常上下剧烈摆动",
            description = "体羽黑白相间，脸颊白净，胸部具显著黑色围裙状大斑。飞行呈典型波浪起伏状，发出清脆“叽叽”声。"
        ),
        BirdSpeciesEntity(
            id = 8,
            chineseName = "普通翠鸟",
            pinyin = "putongcuiniao",
            pinyinAbbr = "ptcn",
            scientificName = "Alcedo atthis",
            englishName = "Common Kingfisher",
            orderName = "佛法僧目",
            familyName = "翠鸟科",
            genusName = "翠鸟属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，栖息于清澈溪流、湖泊和湿地荷塘，捕鱼技巧极高超",
            description = "体长约17厘米。背部至尾羽闪烁耀眼翠绿与钴蓝色，耳羽栗红，胸腹部亮橙色。长而尖的黑色匕首状喙。"
        ),
        BirdSpeciesEntity(
            id = 9,
            chineseName = "戴胜",
            pinyin = "daisheng",
            pinyinAbbr = "ds",
            scientificName = "Upupa epops",
            englishName = "Eurasian Hoopoe",
            orderName = "犀鸟目",
            familyName = "戴胜科",
            genusName = "戴胜属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "夏候鸟或留鸟，喜开阔林地、草坪、农田，常用细长弯曲的喙探寻地下蠕虫",
            description = "头顶具华丽扇状羽冠（受惊或兴奋时竖起如凤冠），羽端黑白斑。体羽黄棕色，双翼黑白相间宽条纹。"
        ),
        BirdSpeciesEntity(
            id = 10,
            chineseName = "大斑啄木鸟",
            pinyin = "dabanzhuomuniao",
            pinyinAbbr = "dbzmn",
            scientificName = "Dendrocopos major",
            englishName = "Great Spotted Woodpecker",
            orderName = "啄木鸟目",
            familyName = "啄木鸟科",
            genusName = "斑啄木鸟属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，主要栖息于各类森林与城市林苑，常以硬尾支撑树干啄木觅食",
            description = "体长约24厘米。背部纯黑，肩羽具大块显著白斑。下腹部及尾下覆羽鲜绯红色，雄鸟后头具鲜红斑块。"
        ),
        BirdSpeciesEntity(
            id = 11,
            chineseName = "大山雀",
            pinyin = "dashanque",
            pinyinAbbr = "dsq",
            scientificName = "Parus cinereus",
            englishName = "Cinereous Tit",
            orderName = "雀形目",
            familyName = "山雀科",
            genusName = "山雀属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，活泼喧闹，森林主要益鸟，常与其他小型林鸟混合群觅食",
            description = "体长约13厘米。头部黑光亮，白颊醒目。喉部黑色并向下延伸一条粗黑“领带”贯穿白色腹部至肛周。"
        ),
        BirdSpeciesEntity(
            id = 12,
            chineseName = "黄腹山雀",
            pinyin = "huangfushanque",
            pinyinAbbr = "hfsq",
            scientificName = "Pardaliparus venustulus",
            englishName = "Yellow-bellied Tit",
            orderName = "雀形目",
            familyName = "山雀科",
            genusName = "黄腹山雀属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "中国特有种，留鸟，栖息于针叶林与阔叶混交林，冬季常降至低地公园",
            description = "体长约10厘米。雄鸟头颈部亮黑，后枕有一小白斑，胸部至腹部呈明亮柠檬黄色，背部蓝黑色。"
        ),
        BirdSpeciesEntity(
            id = 13,
            chineseName = "红尾水鸲",
            pinyin = "hongweishuiou",
            pinyinAbbr = "hwsq",
            scientificName = "Phoenicurus fuliginosus",
            englishName = "Plumbeous Water Redstart",
            orderName = "雀形目",
            familyName = "鹟科",
            genusName = "红尾鸲属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，常立于山涧溪流岩石上，不停上下摆动并展开艳丽的红尾",
            description = "雄鸟通体石板石青色，尾下覆羽及尾羽纯红栗色。雌鸟灰褐色，尾下白色，尾端具暗褐色横斑。"
        ),
        BirdSpeciesEntity(
            id = 14,
            chineseName = "棕头鸦雀",
            pinyin = "zongtouyaque",
            pinyinAbbr = "ztyq",
            scientificName = "Sinosuthora webbiana",
            englishName = "Vinous-throated Parrotbill",
            orderName = "雀形目",
            familyName = "鸦雀科",
            genusName = "汉鸦雀属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，常数只至数十只结群穿梭于低矮灌木丛、芦苇丛，声音嘈杂跳跃敏捷",
            description = "体小圆胖（约12厘米），喙短厚如鹦鹉嘴。头顶及后颈粉红栗色，背部橄榄灰褐色，尾长且常向上翘。"
        ),
        BirdSpeciesEntity(
            id = 15,
            chineseName = "家燕",
            pinyin = "jiayan",
            pinyinAbbr = "jy",
            scientificName = "Hirundo rustica",
            englishName = "Barn Swallow",
            orderName = "雀形目",
            familyName = "燕科",
            genusName = "燕属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "夏候鸟，捕食空中飞虫，喜在屋檐下以泥草筑巢，秋季集群南迁",
            description = "上体深蓝具金属光泽，额及喉部暗栗红色，下体白色。具深叉状剪刀长尾羽，飞行急速灵巧。"
        ),
        BirdSpeciesEntity(
            id = 16,
            chineseName = "绿头鸭",
            pinyin = "lvtouya",
            pinyinAbbr = "lty",
            scientificName = "Anas platyrhynchos",
            englishName = "Mallard",
            orderName = "雁形目",
            familyName = "鸭科",
            genusName = "鸭属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "冬候鸟或旅鸟，湿地常见游禽，常在浅水倒立觅食水草与螺贝",
            description = "雄鸟头部及上颈部呈金属翠绿色，具纯白颈环。胸部栗褐色，中央尾羽向上卷曲如钩。翼镜蓝紫色带白边。"
        ),
        BirdSpeciesEntity(
            id = 17,
            chineseName = "斑嘴鸭",
            pinyin = "banzuiya",
            pinyinAbbr = "bzy",
            scientificName = "Anas zonorhyncha",
            englishName = "Eastern Spot-billed Duck",
            orderName = "雁形目",
            familyName = "鸭科",
            genusName = "鸭属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟或冬候鸟，栖息于湖泊、河流、沼泽，雌雄羽色相似",
            description = "体长约60厘米。通体深褐色，脸部淡灰白色具深色贯眼纹。最显著特征是黑色鸭喙尖端具一截鲜黄色斑。"
        ),
        BirdSpeciesEntity(
            id = 18,
            chineseName = "鸳鸯",
            pinyin = "yuanyang",
            pinyinAbbr = "yy",
            scientificName = "Aix galericulata",
            englishName = "Mandarin Duck",
            orderName = "雁形目",
            familyName = "鸭科",
            genusName = "鸳鸯属",
            protectionLevel = "国家二级",
            iucnStatus = "LC",
            habit = "夏候鸟或留鸟，栖息于山地溪流、林间湖泊，擅游泳并在高大树洞中营巢",
            description = "中国传统文化名鸟。雄鸟羽色极其华丽多彩，具直立的扇状橙黄色银杏羽（帆羽）。雌鸟灰褐色带白眼圈。"
        ),
        BirdSpeciesEntity(
            id = 19,
            chineseName = "苍鹭",
            pinyin = "canglu",
            pinyinAbbr = "cl",
            scientificName = "Ardea cinerea",
            englishName = "Grey Heron",
            orderName = "鹈形目",
            familyName = "鹭科",
            genusName = "鹭属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "夏候鸟或留鸟，大型涉禽，常长时间在水边浅滩静止伫立（“长脖老等”），等待鱼虾",
            description = "体长约90厘米。上体浅石板灰，头白具长黑色冠羽。颈部弯曲呈S形，前颈有数行黑色纵纹。"
        ),
        BirdSpeciesEntity(
            id = 20,
            chineseName = "白鹭",
            pinyin = "bailu",
            pinyinAbbr = "bl",
            scientificName = "Egretta garzetta",
            englishName = "Little Egret",
            orderName = "鹈形目",
            familyName = "鹭科",
            genusName = "白鹭属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "夏候鸟或留鸟，常见于沿海滩涂、稻田与湖泊，常在水中快步奔跑抖脚扰鱼",
            description = "体长约60厘米。全身纯白色，黑喙黑腿，特征显著的是具有鲜黄色脚趾（似穿黄袜子）。繁殖期枕部具细长饰羽。"
        ),
        BirdSpeciesEntity(
            id = 21,
            chineseName = "夜鹭",
            pinyin = "yelu",
            pinyinAbbr = "yl",
            scientificName = "Nycticorax nycticorax",
            englishName = "Black-crowned Night Heron",
            orderName = "鹈形目",
            familyName = "鹭科",
            genusName = "夜鹭属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟或夏候鸟，喜黄昏及夜间出没捕食鱼类，白天多隐蔽在浓密树冠中缩颈打盹",
            description = "体格粗胖。成鸟头顶及背部黑绿色具金属光泽，枕部具数条白色细长辫状饰羽。虹膜鲜血红色。"
        ),
        BirdSpeciesEntity(
            id = 22,
            chineseName = "黑水鸡",
            pinyin = "heishuiji",
            pinyinAbbr = "hsj",
            scientificName = "Gallinula chloropus",
            englishName = "Common Moorhen",
            orderName = "鹤形目",
            familyName = "秧鸡科",
            genusName = "黑水鸡属",
            protectionLevel = "三有",
            iucnStatus = "LC",
            habit = "留鸟，栖息于水草丰茂的湖泊荷塘与沼泽，游泳时头部前后有节奏抖动",
            description = "体羽石板黑褐色，两胁具不规则白斑，尾下两侧具两块纯白斑块。额部具有鲜红色额甲，喙尖端黄色。"
        ),
        BirdSpeciesEntity(
            id = 23,
            chineseName = "丹顶鹤",
            pinyin = "dandinghe",
            pinyinAbbr = "ddh",
            scientificName = "Grus japonensis",
            englishName = "Red-crowned Crane",
            orderName = "鹤形目",
            familyName = "鹤科",
            genusName = "鹤属",
            protectionLevel = "国家一级",
            iucnStatus = "VU",
            habit = "夏候鸟与冬候鸟，珍贵大型涉禽，栖息于开阔沼泽与湿地苇塘，步履安详优雅",
            description = "体长可达150厘米。全身纯白，颈部与颊部黑色，头顶裸露皮肤呈鲜艳朱红色如红宝石。飞翔时次级飞羽黑色。"
        ),
        BirdSpeciesEntity(
            id = 24,
            chineseName = "普通鵟",
            pinyin = "putongkuang",
            pinyinAbbr = "ptk",
            scientificName = "Buteo japonicus",
            englishName = "Eastern Buzzard",
            orderName = "鹰形目",
            familyName = "鹰科",
            genusName = "鵟属",
            protectionLevel = "国家二级",
            iucnStatus = "LC",
            habit = "候鸟或留鸟，中型猛禽，常在开阔丘陵、草甸盘旋滑翔，常停栖在电线杆或枯树顶",
            description = "体长约50厘米。体羽多变（浅色型到暗色型）。翼宽阔，翼下腕斑深黑显著，尾羽展开呈扇形具细黑横纹。"
        ),
        BirdSpeciesEntity(
            id = 25,
            chineseName = "红隼",
            pinyin = "hongsun",
            pinyinAbbr = "hs",
            scientificName = "Falco tinnunculus",
            englishName = "Common Kestrel",
            orderName = "隼形目",
            familyName = "隼科",
            genusName = "隼属",
            protectionLevel = "国家二级",
            iucnStatus = "LC",
            habit = "小型猛禽，具标志性的空中逆风悬停（Hovering）捕鼠捕虫本领",
            description = "雄鸟头灰蓝色，背部砖红色满布黑斑。尾灰蓝具宽大黑色近端斑。常在农田高压线或城市高楼窗台筑巢。"
        )
    )
}
