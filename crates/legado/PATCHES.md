# `crates/legado` 相对上游 `hadc188/reader@4d9b3c5` 改动清单

> 上游原样快照位于 `third_party/hadc188-reader/`（只读不改）。下表按文件登记 `crates/legado/` 相对上游的裁剪、接口重构、沙箱加固与测试迁移原因。

## 1. Crate 清单与入口

- `crates/legado/Cargo.toml`：包名设为 `komga-legado`，`license = "MIT"`；对齐 workspace 依赖，`reqwest` 固定 `=0.12.28` 并启用 `rustls-tls-manual-roots-no-provider` + `rustls`（`ring`）+ `webpki-roots`（不引入 `aws-lc`/`openssl`）；新增 `chardetng` 用于 TXT 编码识别；**L1.5 新增 `fancy-regex = "=0.20.2"`（MIT）** 用于书源 Java 正则回退兼容；去除上游 Tauri、axum/tower 服务端、SQLite/sqlx、TTS、RSS、WebDAV、EPUB/ZIP 等无关依赖。
- `crates/legado/src/lib.rs`：重写为独立库对外入口，导出 `import_sources`、`LegadoEngine`、`EngineConfig`、`JsSandboxConfig`、`HttpTransport`、`CookieStoreProvider`、`BrowserProvider`、`SimulatedBrowserProvider`、**`VerificationCodeProvider` / `RejectVerificationCodeProvider` / `VerificationRequest`（L1.5 新增）**、`MemoryCookieStore`、`txt`（TXT 分章模块）与 `corpus`（离线体检模块）。

## 2. 裁剪与移除的整模块（相对 `third_party/hadc188-reader/src/`）

- 去掉 `api/`、`app/`、`error/`、`server/`、`storage/` 全部目录；
- 去掉 `service/` 下的 Tauri/桌面/外部服务模块（`webview_cookies.rs`、`source_browser.rs`、`local_epub_book.rs`、`rss_service.rs`、`tts_service.rs`、`webdav_service.rs`、`user_service.rs`、`backup_service.rs`、`update_service.rs` 等）；
- 去掉 `model/` 下的非书源/桌面模型（`bookmark.rs`、`replace_rule.rs`、`rss.rs`、`reading_stats.rs`、`tts.rs`、`user.rs`、`mod.rs` 精简导出）；
- 去掉 `util/` 下未用工具（`crypto.rs`、`file.rs`、`mod.rs` 精简导出）。

## 3. 修改与新增的源码文件

- `src/crawler/mod.rs`：仅导出 `fetcher`、`http_client`、`source_session`（`pub(crate)`）与 `url_analyzer`。
- `src/crawler/fetcher.rs`：保留 `HttpMethod`、`RequestSpec`、`FetchResponse`、`StrResponse`、响应编码解码（`decode_body`）与 `data:` URI 解析（`data_uri_response`）；移除上游绑定 `reqwest`/`hyper` 的直连客户端与自签 TLS 放行代码，改派生 `#[derive(Default)]`。
- `src/crawler/http_client.rs`：改为基于 `rustls`（`ring`）+ `webpki-roots` 的默认 `ReqwestTransport`（实现 `HttpTransport` trait，禁用自动重定向、限制单次响应体 ≤ 16 MiB）以及内存 `MemoryCookieStore`（实现 `CookieStoreProvider` trait），去掉上游持久化 Cookie 文件与自签证书跳过策略。
- `src/crawler/source_session.rs`：改为持有 `Arc<dyn HttpTransport>`、`Arc<dyn CookieStoreProvider>` 与 `Arc<dyn BrowserProvider>`，实现 `EngineConfig` 超时、`concurrentRate` 请求间隔限速、最多 10 跳重定向与跨域清理敏感头（`authorization` / `cookie`）；去掉磁盘 `js_store`/SQLite 状态落盘。
- `src/crawler/url_analyzer.rs`：保留规则 URL 构造与请求头解析；`cargo fmt` 格式化整理。
- `src/model/mod.rs`：仅导出 `book`、`book_chapter`、`book_source`、`rule`、`search`。
- `src/model/book_source.rs`：保留 `BookSource`、`ExploreKind` 与旧字段迁移（`book_source_from_value`），为 `BookSource` 增加 `#[serde(flatten)] pub extra` 以保留未知字段；去掉上游依赖 `rusqlite` 的存储辅助方法。
- `src/model/rule.rs`：为 `SearchRule`、`BookInfoRule`、`TocRule`、`ContentRule`、`ReviewRule` 增加 `#[serde(flatten)] pub extra` 以保留并统计未知字段。
- `src/parser/mod.rs`：去掉已裁模块的导出，仅导出 `html`、`js`、`js_binary`、`jsonpath`、`rule_analyzer`、`rule_engine`、`special_content_protector`。
- `src/parser/html.rs`：新增 `pub(crate) fn compile_selector_rule` 供离线体检预编译 CSS/JSoup 选择器；调整 `#[cfg(test)]` 位置并按 clippy 清理手动切片为 `strip_prefix` / `?`。
- `src/parser/js.rs`：
  - 移除 Tauri 窗口桥、桌面 `source_browser`、全局阻塞 `reqwest::Client` 与磁盘 `JS_STORAGE_DIR`/`js_store.json` 读写（禁止脚本读写本机文件）；
  - 新增 `JsSandboxConfig` 注入（`with_sandbox`），在 QuickJS `Runtime` 强制执行时间上限（`set_interrupt_handler`）、内存上限（`set_memory_limit`，并将 `sandbox_memory_limit` 设为 `pub(super)` 供 `js_binary` 复用）、栈深上限（`set_max_stack_size`）与嵌套求值深度上限（≤ 3）；
  - `open_script_browser` 改为通过可替换 `BrowserProvider` 扩展点触发（默认 `SimulatedBrowserProvider`）；
  - 当无 `SourceHttpContext`（如单测直接调用 `with_source` + `eval_js`）时，`__source_get`/`__source_set`/`__source_del`/`login_headers` 回退至内存 `JS_STORE`（按 `source:{url}:{key}` 隔离），`data:` URI 在 `js_request_with_bytes` 内直走 `data_uri_response`，并将 `bv:shared:*`/`cv:shared:*`（Opus 审查时更正：最初误写成 `book:shared:*`，前缀对不上，修复未生效）收敛到线程局部 `THREAD_SHARED_STORE` 消除并发搜索/发现竞态；
  - 新增 `check_syntax`（QuickJS `Function` 语法预编译校验）与 `java_members`（扫描 `JS_PRELUDE`、`java_compat.js` 与 `js.rs` 的 `java_obj.set` 注册名）供 `corpus_check` 使用；
  - 清理 clippy 告警（`too_many_arguments` 注解、`is_multiple_of`、冗余借用等）。
- `src/parser/js_binary.rs`：将内存配额改为按 `(super::js::sandbox_memory_limit() / 64).min(1024 * 1024)` 动态计算；清理冗余借用。
- `src/parser/jsonpath.rs`：按 clippy 建议简化 `value_to_string` 闭包引用。
- `src/parser/rule_engine.rs`：去除对已裁 `storage` 的依赖；新增 `pub(crate) fn precompile_rule` 供离线体检按 `js`/`css`/`xpath`/`jsonpath`/`regex` 预编译校验规则；调整 `#[cfg(test)]` 位置并清理 clippy 告警（`strip_prefix`/`strip_suffix`、冗余 `..Default::default()` 等）。
- `src/parser/special_content_protector.rs`：`cargo fmt` 格式化整理。
- `src/service/mod.rs`：仅导出 `book_service` 与 `local_txt_book`。
- `src/service/book_service.rs`：重写为无状态异步 `LegadoEngine`（`search`、`explore_kinds`、`explore`、`book_info`、`toc`、`content`、`eval_js`、`open_browser`），注入可替换 `HttpTransport`、`CookieStoreProvider`、`BrowserProvider` 与 `EngineConfig`，去掉 SQLite 书架与 Tauri 事件耦合。
- `src/service/local_txt_book.rs`：精简为纯离线 TXT 分章接口（`default_txt_rules`、`split_txt`、`read_txt_chapter`、`TxtRule`、`TxtChapter`、`TxtSplitResult`），保留上游 80 字标题长度与成对括号/卷标题识别规则，新增 BOM + `chardetng` 编码判定（UTF-8 / GB18030 / Big5 / UTF-16LE/BE）与超长章节（> 64 KiB）按换行边界拆片。
- `src/util/mod.rs`、`src/util/regex.rs`（L1.5 新增）& `src/util/text.rs`：裁剪未用导出，新增 `util::regex::compile_legado`（`regex` 优先、`fancy-regex` 回退并限制 `backtrack_limit = 100_000`），并统一替换 `rule_engine.rs`、`html.rs`、`text.rs`、`local_txt_book.rs`、`corpus.rs` 中来自书源/规则的正则调用点。
- `src/parser/html.rs`、`jsonpath.rs`、`rule_engine.rs`、`js.rs`、`crawler/source_session.rs`、`service/book_service.rs`（L1.5 补缺）：补齐 `#bookinfo@p.[-1,-2]` 与 `tag.li.!0` 索引解析、`.[?(...)]` / `$.` / 大小写无关前缀识别；搜索/发现/目录（含并行目录工作线程）条目间清空 `bv:shared:*`/`cv:shared:*`；新增 `VerificationCodeProvider` 扩展点与 `refreshTocUrl`、`getVerificationCode`、`initUrl`、`removeCookie`、`getUserAgent`、`importScript`、`refreshBookUrl`、`sleep`（≤5s 且计入沙箱预算）、`refreshContent`、`refreshBookInfo`、`base64Decoder` 共 11 个 `java.*` 函数。
- `src/corpus.rs` & `examples/corpus_check.rs`（L1/L1.5）：实现离线书源体检工具（递归扫描 `.json`/`.txt`，按 `bookSourceUrl` 取最新 `lastUpdateTime` 去重，过滤 `--since` 到 2100 年区间，统计导入失败前 20 原因、按字段语义分类统计预编译失败并保留截断至 200 字的规则原文、未知字段 Top 20 与缺失 `java.*` 函数清单）。
- **L2a 最小扩展**：
  - `src/lib.rs`：`JsSandboxConfig` 新增 `verification_timeout`（默认 180 秒）；`EngineConfig` 新增 `default_request_interval`（默认 `None`）；新增 `LoginResult` 结构体。
  - `src/crawler/source_session.rs`：`wait_for_slot` 支持 `concurrentRate` 纯毫秒格式（如 `"0"`、`"500"`）与 `"count/ms"` 格式，未配置 `concurrentRate` 时回落到 `EngineConfig::default_request_interval`。
  - `src/parser/js.rs`：`JS_DEADLINE` 改为可动态调整的共享截止时间（`Arc<Mutex<Instant>>`），`java_get_verification_code` 等待验证码期间按 `verification_timeout` 临时延长截止并在完成后恢复剩余 CPU 预算，避免人工输入验证码触发 5 秒 JS 执行超时。
  - `src/service/book_service.rs`：新增 `LegadoEngine::{login, set_login_info, get_login_info, set_login_header, get_login_header, clear_login_state}`，支持表单登录执行 `loginUrl`（JS 或 URL 模板）与持久化状态回填/清理。
  - `src/corpus.rs`：新增 `inspect_source_value`、`SourceStaticCheck`、`SourceCheckCategory`，复用现有离线体检逻辑输出单源导入预检分类（`ready`/`limited`/`invalid`）及 `needs_js`/`needs_login`/`needs_browser`/`missing_java_apis` 标记。
- **L4a 并发名额、排队暂停计时与 JS 让出/取消扩展**：
  - `src/concurrency.rs`（L4a 新增）与 `src/lib.rs`：新增 `RequestPriority`（`Foreground`/`Background`）、`PriorityGate`（为前台保留至少 1/4 且不少于 1 个名额，`limit == 1` 共用不死锁）、`ExecutionBudget`（排队期间暂停计时与 `run_with_pausable_timeout`）、`JsCancelSignal` 与 `task_local!` `RequestContext`；`EngineConfig` 新增 `js_concurrency`（默认 4）。
  - `src/service/book_service.rs`：`LegadoEngine` 持有 `js_gate`（并支持 `with_js_gate`），`run_source_task` 在 `spawn_blocking` 前暂停预算申请 JS 名额并将名额移入阻塞闭包内直到真正结束才释放，同时注册 `CancelOnDrop` 在任务被取消或超时丢弃时通知协作取消；新增 `explore_kinds_async`。
  - `src/parser/js.rs`：`run_blocking_async` 在 `java.ajax`/`importScript`/`resolve_js_lib_entry`/`refreshTocUrl`/`open_script_browser`/`getVerificationCode` 等待网络/验证码/浏览器期间暂时释放当前线程持有的 JS 名额并在完成后重新申请（扣除重申等待时间、响应 `JsCancelSignal`），`with_limited_context` 中断处理器、`java.sleep` 及 `JsThreadContext` 均接入取消信号。
  - `src/crawler/source_session.rs`：`SourceHttpContext::request` 改为 `run_with_pausable_timeout`，等待并发名额时不消耗单次请求超时。
- **L4c 补丁**：`src/concurrency.rs` 新增 `ExecutionBudget::pause_only()`，供「测试全部书源」等仅需排队暂停计时的场景使用。

## 4. 迁移与新增测试说明

- `crates/legado/tests/upstream.rs` 与 `crates/legado/tests/upstream/*.rs`：
  - 从上游 `third_party/hadc188-reader/tests/` 迁入全部 55 个非联网测试文件（共 334 条测试；不迁入 `live_installed_sources.rs`、`live_source_smoke.rs`、`rss_repo_source_live.rs`、`e2e/` 与 `fixtures/`，以及 `offline_source_matrix.rs` 中 1 条和 `search_source_compat.rs` 中 2 条联网用例）。
  - 统一将 `reader_rust::` 导入改为 `komga_legado::`；`js_compat.rs` 的 AES 明文断言保留上游原文 `"http://api.lemiyigou.com/655/655791/70398.json"`，其余测试中非必需真实域名的夹具地址替换为 `.test`/`.example`；`source_object_fields.rs` 为两个并发读写 `source.setVariable` 的用例分配独立 `.example.test` 地址避免共享 `JS_STORE` 竞态；`local_txt_book.rs` 前 12 条改为调用新 `komga_legado::txt` 接口；清理 `source_comments_compat.rs` 与 `search_source_compat.rs` 的 clippy 告警。
  - **223 条原样通过**；其余 **111 条保留并标 `#[ignore = "..."]`**（均因依赖 L1 刻意裁剪的旧桌面宿主能力，未删除任何一条）：
    - 窗口 / 网页面板 / 登录 UI / 窗口 Cookie（41 条：`source_browser_routing` 12、`source_login_panels` 6、`source_login_aggregate` 5、`source_login_window_session` 5、`source_panel_inline_html` 5、`source_window_cookie_scope` 5、`source_browser_await` 3）
    - 已裁本地书架、评论、RSS、更新与管理服务（37 条：`local_epub_book` 12、`local_txt_book` 9、`book_source_validation` 5、`source_comments_cache` 3、`source_comments_compat` 3、`rss_single_url_sources` 2、`version_update` 2、`book_read_config_compat` 1）
    - 旧 `BookService` / 原生 `reqwest` 线级伪站 / 上游外部语料（33 条：`source_runtime_compat` 7、`search_source_compat` 4、`explore_refactor` 4、`offline_source_matrix` 3、`source_request_headers_wire` 3、`book_source_compat` 2、`book_source_headers` 2、`source_tls_policy` 2、`source_xpath_and_redirect` 2、`source_ajax_all_and_url_js` 1、`source_cross_host_redirect` 1、`source_import_type_tolerance` 1、`source_rule_regressions` 1）。
- `crates/legado/tests/komga_api.rs`、`komga_txt_split.rs`、`komga_corpus_check.rs`、`komga_l15_regex.rs`、`komga_l15_shared_scope.rs`、`komga_l15_java_apis.rs`、`komga_l4a_concurrency.rs`：覆盖 L1、L1.5 与 L4a（`PriorityGate` 前台预留与 `1` 共用、`java.ajax` 与验证码等待让出/重申 JS 名额、嵌套 JS+`java.ajax` 限额 `1` 无死锁、丢弃任务协作取消 JS 并归还名额）全部离线回归用例。
