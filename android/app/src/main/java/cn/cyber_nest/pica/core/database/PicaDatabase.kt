package cn.cyber_nest.pica.core.database

import android.content.Context
import androidx.room.Database
import androidx.room.Room
import androidx.room.RoomDatabase
import androidx.room.TypeConverters
import androidx.room.migration.Migration
import androidx.sqlite.db.SupportSQLiteDatabase
import cn.cyber_nest.pica.core.database.converter.Converters
import cn.cyber_nest.pica.core.database.dao.BirdReportRecordDao
import cn.cyber_nest.pica.core.database.dao.BirdReportSpeciesDao
import cn.cyber_nest.pica.core.database.dao.BirdSpeciesDao
import cn.cyber_nest.pica.core.database.dao.BirdingTripDao
import cn.cyber_nest.pica.core.database.dao.ObservationRecordDao
import cn.cyber_nest.pica.core.database.dao.PlumeSpeciesDao
import cn.cyber_nest.pica.core.database.entity.BirdReportRecordEntity
import cn.cyber_nest.pica.core.database.entity.BirdReportSpeciesEntity
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.database.entity.BirdingTripEntity
import cn.cyber_nest.pica.core.database.entity.ObservationRecordEntity
import cn.cyber_nest.pica.core.database.entity.PlumeSpeciesDetailEntity
import cn.cyber_nest.pica.core.database.entity.PlumeSpeciesEntity

@Database(
    entities = [
        BirdSpeciesEntity::class,
        BirdingTripEntity::class,
        ObservationRecordEntity::class,
        BirdReportSpeciesEntity::class,
        BirdReportRecordEntity::class,
        PlumeSpeciesEntity::class,
        PlumeSpeciesDetailEntity::class
    ],
    version = 7,
    exportSchema = false
)
@TypeConverters(Converters::class)
abstract class PicaDatabase : RoomDatabase() {

    abstract fun birdSpeciesDao(): BirdSpeciesDao
    abstract fun birdingTripDao(): BirdingTripDao
    abstract fun observationRecordDao(): ObservationRecordDao
    abstract fun birdReportSpeciesDao(): BirdReportSpeciesDao
    abstract fun birdReportRecordDao(): BirdReportRecordDao
    abstract fun plumeSpeciesDao(): PlumeSpeciesDao

    companion object {
        private const val DATABASE_NAME = "pica_birds.db"

        /** v1 → v2：观测记录增加「语音速记录音路径」列 */
        private val MIGRATION_1_2 = object : Migration(1, 2) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE observation_records ADD COLUMN voiceMemoPath TEXT")
            }
        }

        /** v2 → v3：增加「中国观鸟记录中心个人生涯名录」表 */
        private val MIGRATION_2_3 = object : Migration(2, 3) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    """
                    CREATE TABLE IF NOT EXISTS `bird_report_species` (
                        `id` INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
                        `taxonName` TEXT NOT NULL,
                        `latinName` TEXT,
                        `taxonId` INTEGER,
                        `plumeSpeciesId` INTEGER,
                        `firstSeenTime` TEXT,
                        `firstSeenLocation` TEXT,
                        `recordCount` INTEGER NOT NULL,
                        `syncedAt` INTEGER NOT NULL
                    )
                    """.trimIndent()
                )
                db.execSQL("CREATE INDEX IF NOT EXISTS `index_bird_report_species_taxonName` ON `bird_report_species` (`taxonName`)")
                db.execSQL("CREATE INDEX IF NOT EXISTS `index_bird_report_species_latinName` ON `bird_report_species` (`latinName`)")
                db.execSQL("CREATE INDEX IF NOT EXISTS `index_bird_report_species_plumeSpeciesId` ON `bird_report_species` (`plumeSpeciesId`)")
            }
        }

        /**
         * v3 → v4：增加「plume_wire 后端图鉴缓存」两张表。
         *
         * - `plume_species_cache`：`GET /api/species` 全量目录（后端种 id 主键，localSpeciesId 为客户端映射）；
         * - `plume_species_detail_cache`：`GET /api/species/{id}` 的整包 JSON。
         *
         * 只建表加索引，不动既有数据；目录是纯缓存，旧版本没有它也不影响本地图鉴。
         */
        private val MIGRATION_3_4 = object : Migration(3, 4) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    """
                    CREATE TABLE IF NOT EXISTS `plume_species_cache` (
                        `backendId` INTEGER NOT NULL,
                        `localSpeciesId` INTEGER,
                        `zhName` TEXT,
                        `scientificName` TEXT NOT NULL,
                        `enName` TEXT,
                        `familyZh` TEXT,
                        `familySci` TEXT,
                        `iucn` TEXT,
                        `cnProtection` TEXT,
                        `sightingCount` INTEGER NOT NULL,
                        `recentCount` INTEGER NOT NULL,
                        `imageUrl` TEXT,
                        `imageThumbUrl` TEXT,
                        `imageAttribution` TEXT,
                        `imageLicense` TEXT,
                        `profileJson` TEXT,
                        `aliasesJson` TEXT,
                        `syncedAt` INTEGER NOT NULL,
                        PRIMARY KEY(`backendId`)
                    )
                    """.trimIndent()
                )
                db.execSQL("CREATE INDEX IF NOT EXISTS `index_plume_species_cache_localSpeciesId` ON `plume_species_cache` (`localSpeciesId`)")
                db.execSQL("CREATE INDEX IF NOT EXISTS `index_plume_species_cache_scientificName` ON `plume_species_cache` (`scientificName`)")
                db.execSQL("CREATE INDEX IF NOT EXISTS `index_plume_species_cache_zhName` ON `plume_species_cache` (`zhName`)")
                db.execSQL(
                    """
                    CREATE TABLE IF NOT EXISTS `plume_species_detail_cache` (
                        `backendId` INTEGER NOT NULL,
                        `detailJson` TEXT NOT NULL,
                        `syncedAt` INTEGER NOT NULL,
                        PRIMARY KEY(`backendId`)
                    )
                    """.trimIndent()
                )
            }
        }

        /**
         * v4 → v5：增加「观鸟记录中心原始记录」表。
         *
         * 之前只把记录中心的数据按种聚合成本地名录，原始记录（时间/地点/只数）用完就丢；
         * 这张表把它们落盘，离线也能查历史。纯新增表，不动既有数据。
         */
        private val MIGRATION_4_5 = object : Migration(4, 5) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    """
                    CREATE TABLE IF NOT EXISTS `bird_report_records` (
                        `id` INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
                        `serialId` TEXT,
                        `taxonId` INTEGER,
                        `taxonName` TEXT NOT NULL,
                        `latinName` TEXT,
                        `englishName` TEXT,
                        `startTime` TEXT,
                        `endTime` TEXT,
                        `provinceName` TEXT,
                        `cityName` TEXT,
                        `districtName` TEXT,
                        `pointName` TEXT,
                        `taxonCount` INTEGER NOT NULL,
                        `activityId` INTEGER,
                        `outsideType` INTEGER NOT NULL,
                        `plumeSpeciesId` INTEGER,
                        `syncedAt` INTEGER NOT NULL
                    )
                    """.trimIndent()
                )
                db.execSQL("CREATE INDEX IF NOT EXISTS `index_bird_report_records_startTime` ON `bird_report_records` (`startTime`)")
                db.execSQL("CREATE INDEX IF NOT EXISTS `index_bird_report_records_taxonName` ON `bird_report_records` (`taxonName`)")
                db.execSQL("CREATE INDEX IF NOT EXISTS `index_bird_report_records_serialId` ON `bird_report_records` (`serialId`)")
                db.execSQL("CREATE INDEX IF NOT EXISTS `index_bird_report_records_plumeSpeciesId` ON `bird_report_records` (`plumeSpeciesId`)")
            }
        }

        /**
         * v5 → v6：历史列（已弃用，仅为兼容已安装版本保留）。
         *
         * 原本想给记录中心名录/原始记录加「存疑」标记，但记录中心只在小计里给了存疑种数量，
         * 没有公开的明细接口，认不出具体是哪几个种。现已从模型与界面里全部移除，
         * 这两列不再被读写；迁移保留是因为已经装过 v6 的设备无法降级（Room 不允许版本回退）。
         */
        private val MIGRATION_5_6 = object : Migration(5, 6) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE bird_report_species ADD COLUMN isDoubt INTEGER NOT NULL DEFAULT 0")
                db.execSQL("ALTER TABLE bird_report_records ADD COLUMN isDoubt INTEGER NOT NULL DEFAULT 0")
            }
        }

        /** v6 → v7：行程与目击记录补充跨端同步键 clientUid 与 updatedAt */
        private val MIGRATION_6_7 = object : Migration(6, 7) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE birding_trips ADD COLUMN clientUid TEXT NOT NULL DEFAULT ''")
                db.execSQL("ALTER TABLE birding_trips ADD COLUMN updatedAt INTEGER NOT NULL DEFAULT 0")
                db.execSQL("UPDATE birding_trips SET clientUid = 'android-trip-' || id, updatedAt = startTime WHERE clientUid = ''")
                db.execSQL("ALTER TABLE observation_records ADD COLUMN clientUid TEXT NOT NULL DEFAULT ''")
                db.execSQL("ALTER TABLE observation_records ADD COLUMN updatedAt INTEGER NOT NULL DEFAULT 0")
                db.execSQL("UPDATE observation_records SET clientUid = 'android-obs-' || id, updatedAt = timestamp WHERE clientUid = ''")
            }
        }

        @Volatile
        private var INSTANCE: PicaDatabase? = null

        fun getInstance(context: Context): PicaDatabase {
            return INSTANCE ?: synchronized(this) {
                INSTANCE?.let { return@synchronized it }
                val instance = Room.databaseBuilder(
                    context.applicationContext,
                    PicaDatabase::class.java,
                    DATABASE_NAME
                ).addMigrations(MIGRATION_1_2, MIGRATION_2_3, MIGRATION_3_4, MIGRATION_4_5, MIGRATION_5_6, MIGRATION_6_7).build()
                INSTANCE = instance
                instance
            }
        }
    }
}
