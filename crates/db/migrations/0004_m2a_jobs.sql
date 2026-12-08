-- 队列放在主库，与扫描落库及下游任务共享事务。
-- Komga 参考 V20231013114850__tasks.sql、TasksDao.kt、Task.kt。
-- key 对应 TASK.ID，kind 对应 TASK.SIMPLE_TYPE / CLASS，entity_id 和 deep 来自 TASK.PAYLOAD。
-- 常规扫描与深扫共用一个 key，同键请求按深扫优先合并。
-- priority 对应 TASK.PRIORITY，owner 对应 TASK.OWNER，enqueued_at_ms 对应 TASK.LAST_MODIFIED_DATE 的排序用途。
-- M2a 全局单消费者，覆盖 TASK.GROUP_ID 的排斥用途。lease、generation、attempts、错误与退避为新增机制。
CREATE TABLE job (
    key TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('scan_library', 'analyze_book', 'refresh_book', 'refresh_series', 'empty_trash')),
    entity_id TEXT NOT NULL,
    deep INTEGER NOT NULL DEFAULT 0 CHECK (deep IN (0, 1)),
    priority INTEGER NOT NULL,
    generation INTEGER NOT NULL DEFAULT 1,
    owner TEXT,
    lease_until_ms INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0,
    enqueued_at_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER)),
    available_at_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER)),
    last_error TEXT,
    failed_at_ms INTEGER,
    CHECK ((owner IS NULL) = (lease_until_ms IS NULL))
);

CREATE INDEX idx_job_ready ON job(priority DESC, enqueued_at_ms, key) WHERE failed_at_ms IS NULL;
CREATE INDEX idx_job_leases ON job(lease_until_ms) WHERE owner IS NOT NULL;
