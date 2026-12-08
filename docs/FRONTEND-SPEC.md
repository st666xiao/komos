# komga-rs 前端规范

> 本规范基于仓库实际代码整理，供后续修改前端源码、编写内置/第三方主题包及 AI 辅助开发对照使用。不记录尚未实现的功能（如插件系统、自定义 CSS）。

---

## 第一部分：主题包规范（规范 1）

> 给 AI 写主题包用的精简规则见 [web/src/themes/ai-theme-rules.txt](../web/src/themes/ai-theme-rules.txt)。

主题包是一份纯数据描述，仅包含配色、少量固定枚举/整数与最多两张背景图；**不含 CSS、HTML、JS、SVG 或字体**。前端应用前会再次白名单校验，仅通过 `root.style.setProperty(...)` 逐项写入 CSS 变量（`web/src/lib/appearance.ts`），绝不拼接 `<style>` 文本或 `innerHTML`。

### 1. 文件格式与字段（`crates/server/src/m9_themes/format.rs`、`web/src/lib/appearance.ts`）

支持两种上传格式：
- `*.json`：纯 `theme.json`，**禁止**引用 `background`。
- `*.zip`：根目录必须有 `theme.json`，可选 `assets/` 下最多 2 张背景图。

| 字段 | 必填 | 校验规则与默认值 |
|---|---|---|
| `spec` | 是 | 整数，当前仅支持 `1`（`> 1` 返回 `unsupported_spec`） |
| `id` | 是 | `^[a-z0-9][a-z0-9-]{1,38}$`（2–39 字符）；`genkou`、`plain`、`slate` 保留给内置风格（`web/src/themes/*.json`） |
| `name` | 是 | 1–40 字符，无控制字符，**不可全空白**，按纯文本显示 |
| `version` | 是 | `主.次.修`，每段 `0–9999` 且**无前导零** |
| `author` / `description` | 否 | 0–60 / 0–200 字符，无控制字符，按纯文本显示 |
| `light` / `dark` | 是 | 昼（`light`）夜（`dark`）两套方案必须齐全 |
| `*.colors` | 是 | 必须写全下节 13 个颜色键，一律 `#rrggbb`（入库与生效时归一化为小写） |
| `*.lineAlpha` | 否 | `0.08–0.30`（按 3 位小数取整），缺省 `0.12`；用于计算 `--line` |
| `*.grid` | 否 | 布尔值，是否显示原稿纸格线，缺省 `true` |
| `*.shadow` | 否 | `hard`、`hard-sm`、`none`，缺省 `hard`（浅色阴影由 `ink` 算出：`hard` 0.85、`hard-sm` 0.6；深色阴影固定纯黑 `rgba(0, 0, 0, ...)`：`hard` 0.55/0.5、`hard-sm` 0.45/0.4） |
| `*.background` | 否 | 仅 ZIP 可用，`^assets/[a-z0-9-]{1,40}\.(png|jpg|jpeg|webp)$`；服务端落盘后改写为 `assets/<32位SHA-256前缀>.webp`（`crates/server/src/m9_themes/store.rs`） |
| `headingFont` | 否 | `serif` 或 `sans`，缺省 `serif`（为 `sans` 时注入 `--serif: var(--sans)`） |
| `posterRadius` | 否 | 整数 `0–8`（px），缺省 `3` |
| `button` / `density` | 否 | `ink` \| `thin` \| `round`；`tight` \| `std` \| `loose`（建议值） |

- **建议值规则**：`button`、`density`、`background` 为建议值；在外观页切入主题时带出未手动修改的项，切走时仅撤回未手动改动的项（`web/src/components/me/MeAppearance.vue`）。
- **保留字段**：`layout`、`blocks` 在规范 1 忽略并在 `/check` 与安装响应的 `ignoredFields` 中告知，但仍计入整份 JSON 的 64 KiB 与嵌套 ≤ 6 层限制。

### 2. 允许覆盖与派生的变量（`web/src/styles/tokens.css`、`web/src/lib/appearance.ts`）

- **13 个可写颜色键**：`paper` `raised` `raised-2` `ink` `text` `dim` `faint` `hanko` `on-hanko` `gold` `ok` `warn` `error-text`。
- **自动派生变量（包内不可直接书写）**：`--line`（`text` + `lineAlpha`）、`--grid`（`text` 叠加 `0.035` 暗 / `0.05` 亮，或 `transparent`）、`--src-bg`（`paper` 叠加 `0.85` 暗 / `0.92` 亮）、`--shadow`、`--shadow-sm`、`--focus`（`= hanko`）、`--serif`、`--poster-radius`。内置默认 `genkou` 直接使用 `tokens.css` 原值，不写入内联变量。
- **禁止修改**：`--sans` `--mono` `--snap` `--theme-duration` `--ink-w*` `--radius`、z-index、布局尺寸，以及三个阅读器变量（见第二部分第 8 节）。

### 3. 大小上限与图片重编码（`crates/server/src/m9_themes/{format.rs,mod.rs}`、`crates/imaging/src/{lib.rs,render.rs}`）

| 项目 | 限制与处理方式 |
|---|---|
| 主题包上传 | `file` 字段 ≤ 8 MiB；multipart 整包（含表单头）上限 `8 MiB + 256 KiB`；原始请求体 ≤ 8 MiB |
| 独立背景图上传 | `file` 字段 ≤ 5 MiB；multipart 整包上限 `5 MiB + 256 KiB` |
| `theme.json` | ≤ 64 KiB，合法 UTF-8，嵌套 ≤ 6 层，禁重复键与尾部多余内容 |
| ZIP 结构 | 1–4 条目（含 `assets/` 目录项），解压合计 ≤ 12 MiB（边解边数）；EOCD 条目数与实际一致（拒完全重名）、忽略大小写不重名；拒加密/符号链接/绝对路径/`..`/`.`/反斜杠及头声明大小与实际不符 |
| 单图头校验 | ≤ 5 MiB，宽与高 ≤ 8192，总像素 ≤ 16,000,000（解码前读头）；仅收 PNG/JPEG/WebP；ZIP 内额外要求扩展名与魔数一致 |
| 图片重编码 | libvips 串行（全局信号量 1 + `heavy` 闸门），动图取首帧（WebP `n=1`），最长边缩至 ≤ 2560，剥离元数据（`strip=1`）输出静态 WebP（`Q=85`）；失败即拒绝整包 |
| 已装主题包数 | 最多 20 个（含损坏不可用目录；同 `id` 替换不占新槽位） |

### 4. 校验顺序、接口与存储

- **服务端校验顺序**（最多一次返回 20 条 `issues`，`path` 与 `actual` 去控制字符并截断至 60 字符）：大小与魔数 → ZIP 结构安全 → 严格 JSON 与 `spec` → 未知字段（除 `layout`/`blocks`） → 类型/范围/内置 ID → 对比度 → 图片存在性/未被引用/头校验与重编码。
- **8 组接口**（`crates/server/src/m9_themes/mod.rs`、`web/src/api/themes.ts`）：
  - `GET /api/rr/v1/themes`（需登录）：返回 `themes`、`maxInstalled`、`userBackgroundUrl`、`siteBackgroundUrl`；可用包带 `sizeBytes`，管理员额外带 `usedByCount`。
  - `POST /api/rr/v1/themes/check`（管理员）：返回 `action`（`install|replace|reinstall|downgrade`）、`existingVersion`、`ignoredFields`、`images`、`theme`。
  - `POST /api/rr/v1/themes`（管理员）：支持 `expectedVersion`（首装或损坏包传 `""`），状态冲突返回 `409 version_conflict`；使用 `.tmp-*` / `.bak-*` 原子落盘并持锁至写入完成。
  - `DELETE /api/rr/v1/themes/{id}`（管理员）：删除包目录，返回 `affectedUsers` 与 `wasSiteDefault`。
  - `GET /api/rr/v1/themes/{id}/background/{light|dark}`（需登录）：返回静态 WebP，`X-Content-Type-Options: nosniff`、`Content-Disposition: inline`、`Cache-Control: private`、`ETag`/304。
  - `GET /api/rr/v1/themes/site`（免登录）：供登录/初始化页读取全站主题包配色与固定选项（不含名称/作者/说明/图片），`Cache-Control: no-store`，无或不可用返回 `204`。
  - `GET/PUT/DELETE /api/rr/v1/appearance/background`（个人背景图，需登录）。
  - `GET/PUT/DELETE /api/rr/v1/appearance/site-background`（全站背景图，读需登录，写/删需管理员）。
- **版本兼容与安全边界**：`spec > 1` 拒绝；若已装包在新规范下不合规，不删文件而标 `available: false` 与 `unavailableReason`，前端保留已选 `style` 并暂退回全站默认或 `genkou`（按会话提示一次）。日志仅记 `theme_id`、`version`、`action`、`result`/`code`；目录链禁止符号链接，启动时 `startup_cleanup` 清理 `.tmp-*`/`.rm-*` 并恢复 `.bak-*`。
- **数据落盘位置**：
  - 个人外观：`user_pref` 键 `appearance`（`PATCH /api/rr/v1/preferences` 与 `PATCH /api/v1/client-settings/user` 共同校验，`crates/server/src/m5_personal.rs`、`crates/server/src/compat/client_settings.rs`），仅存改过的键；传 `null` 恢复全站。
  - 全站默认：`global_pref` 键 `rr.appearance`（`PATCH /api/v1/client-settings/global`，服务端强制 `allow_unauthorized = 1`）。
  - 磁盘目录：主题包 `<data_dir>/themes/<id>/`（`theme.json` + `assets/<hash32>.webp`）；个人/全站背景图 `<data_dir>/appearance/users/<user_id>/<hash32>.webp`（删账号时清理，见 `crates/server/src/auth.rs`、`crates/server/src/compat/users.rs`）与 `<data_dir>/appearance/site/<hash32>.webp`。
  - 昼夜主题与前端缓存：`user_pref` 键 `theme`（`paper|ink|system`）+ `localStorage` `komga-theme`；外观缓存拆为 `komga-appearance-site`、`komga-appearance-user`、`komga-appearance-paint`（登出/换账号清个人项与 `paint.user`，保留 `site` 供登录页首屏防闪）及 `sessionStorage` `komga-appearance-dismissed`。
- **`appearance` 合并结构**：出厂值为 `{"style":"genkou","button":"ink","density":"std","background":{"kind":"grid","sheet":94,"fit":"cover"}}`（`sheet` 整数 `90–100`、`kind` 为 `grid|plain|theme|own`、`fit` 为 `cover|tile`）；合并顺序为 `出厂 < 全站默认 < 个人`（逐项合并）。

### 5. 对比度下限（`format.rs`、`appearance.ts`、`crates/server/tests/fixtures/m9_themes/contrast_cases.json`）

按 WCAG 2 相对亮度分别检查 `light` 与 `dark` 两套配色，取各底色中最低值：

| 前景 | 底色 | 最低对比度 |
|---|---|---|
| `text` | `paper`、`raised`、`raised-2` | `7.0` |
| `dim` | `paper`、`raised`、`raised-2` | `4.5` |
| `ink`、`error-text` | `paper`、`raised` | `4.5` |
| `hanko` | `paper`、`raised` | `3.5` |
| `on-hanko` | `hanko` | `3.5` |
| `faint`、`gold`、`ok`、`warn` | `paper`、`raised` | `3.0` |

背景图透底校核：模拟 `paper` 以 `90%` 不透明度叠加纯黑（`#000000`）与纯白（`#ffffff`）底色，要求最坏情况下仍满足 **`text >= 7.0` 且 `dim >= 4.5`**（三个内置风格实测最低为 `text 10.81`、`dim 4.71`）。

### 6. 最小可导入示例（可直接保存为 `tea-paper.json` 导入）

```json
{
  "spec": 1,
  "id": "tea-paper",
  "name": "茶纸",
  "version": "1.0.0",
  "light": {
    "colors": {
      "paper": "#f3efe4",
      "raised": "#faf7ef",
      "raised-2": "#e7e0cf",
      "ink": "#21241d",
      "text": "#1c2019",
      "dim": "#4f5547",
      "faint": "#6f7666",
      "hanko": "#2f6b4f",
      "on-hanko": "#ffffff",
      "gold": "#83641f",
      "ok": "#2f7547",
      "warn": "#8a5c10",
      "error-text": "#8b241c"
    }
  },
  "dark": {
    "colors": {
      "paper": "#151814",
      "raised": "#1d211b",
      "raised-2": "#262b23",
      "ink": "#d6ded1",
      "text": "#e4ebe0",
      "dim": "#9aa594",
      "faint": "#768271",
      "hanko": "#62b08a",
      "on-hanko": "#0d1c14",
      "gold": "#c6ab70",
      "ok": "#78b48c",
      "warn": "#d6a85a",
      "error-text": "#f3c7c1"
    }
  }
}
```

---

## 第二部分：前端源码规范

### 1. 技术栈与目录结构（`web/package.json`、`web/tsconfig.json`、`web/vite.config.ts`）

Vue 3.5 + Vue Router 4.6 + TypeScript 5.9（`strict: true`）+ Vite 6.4，无 UI 组件库与外部状态库；运行时依赖仅 `vue`、`vue-router`、`@readium/navigator`、`@readium/shared`、`qrcode-generator`。

| 路径 | 职责 |
|---|---|
| `web/index.html`、`web/src/main.ts` | 首屏防闪内联白名单脚本；加载样式、初始化昼夜/外观与挂载 `web/src/App.vue` |
| `web/src/router.ts` | 全部前端路由、认领/鉴权/权限守卫与阅读器/公开页外观模式切换 |
| `web/src/api/` | HTTP 与 SSE 封装（`client.ts`、`themes.ts`、`personal.ts`、`clientSettings.ts`、`sse.ts` 等） |
| `web/src/pages/` | 路由级页面组件（含 `Home.vue`、`Shelf.vue`、`Me.vue`、`Admin.vue` 等） |
| `web/src/components/` | 按业务域分目录：`admin`、`catalog`、`collections`、`creators`、`doujin`、`find-read`、`home`、`layout`、`login`、`me`、`novel`、`reader`、`readlists`、`setup`、`shelf`、`triage` |
| `web/src/lib/` | 纯逻辑模块、运行时状态与单元测试 `*.test.ts`（`appearance.ts`、`themes.ts`、`room-preferences.ts`、`client-settings.ts`、`tokens.test.ts` 等） |
| `web/src/styles/` | `tokens.css`、`base.css`、`theme.ts`、各模块样式与三个阅读器专用样式 |
| `web/src/themes/` | 内置三套主题 JSON：`genkou.json`、`plain.json`、`slate.json` |
| `web/src/i18n/` | 文案字典 `zh.ts` 与带参数类型检查的 `t()` / `translatedError()`（`index.ts`） |
| `web/e2e/` | Playwright 端到端用例、测试服务器启动器 `server.ts` 与合成数据生成器 |

### 2. 设计令牌全表（`web/src/styles/tokens.css`，共 33 个 CSS 变量）

| 分类 | 变量名 | 暗色默认（`:root`） | 亮色默认（`[data-theme="paper"]`） |
|---|---|---|---|
| 表面与纸张 | `--paper` | `#161310` | `#f2ecdd` |
|  | `--raised` | `#201b15` | `#fbf7ee` |
|  | `--raised-2` | `#2a241c` | `#e7dfcc` |
| 墨线与文字 | `--ink` | `#e8e0cd` | `#1c1c1c` |
|  | `--text` | `#ece5d3` | `#1c1c1c` |
|  | `--dim` | `#a39a86` | `#5f594b` |
|  | `--faint` | `#7a7260` | `#8a8471` |
| 强调与语义 | `--hanko` | `#e04536` | `#d9382c` |
|  | `--on-hanko` | `#fff4ec` | 沿用 `:root`（`#fff4ec`） |
|  | `--gold` | `#c9a86a` | `#a07c36` |
|  | `--ok` | `#6fae83` | `#3f8a57` |
|  | `--warn` | `#d9a441` | `#a87414` |
|  | `--error-text` | `#f6c9c2` | `#8b241c` |
| 派生辅助 | `--line` | `rgba(236, 229, 211, .10)` | `rgba(28, 28, 28, .14)` |
|  | `--grid` | `rgba(236, 229, 211, .035)` | `rgba(28, 28, 28, .05)` |
|  | `--src-bg` | `rgba(22, 19, 16, .82)` | `rgba(242, 236, 221, .9)` |
|  | `--shadow` | `5px 5px 0 rgba(0, 0, 0, .55)` | `5px 5px 0 rgba(28, 28, 28, .85)` |
|  | `--shadow-sm` | `3px 3px 0 rgba(0, 0, 0, .5)` | `3px 3px 0 rgba(28, 28, 28, .85)` |
|  | `--focus` | `var(--hanko)` | 沿用 `:root`（`var(--hanko)`） |
| 字体与动效 | `--serif` | `"Songti SC", "Noto Serif SC", "Source Han Serif SC", serif` | 同上 |
|  | `--sans` | `-apple-system, "PingFang SC", "Hiragino Sans GB", sans-serif` | 同上 |
|  | `--mono` | `"JetBrains Mono", "SF Mono", Menlo, monospace` | 同上 |
|  | `--snap` | `cubic-bezier(.2, .8, .25, 1)` | 同上 |
|  | `--theme-duration` | `.3s`（`prefers-reduced-motion: reduce` 时 `0s`） | 同上 |
| 线宽与圆角 | `--ink-w` / `--ink-w-thin` | `3px` / `2px` | 同上 |
|  | `--radius` / `--poster-radius` | `0px` / `3px` | 同上 |
| 按钮预设 | `--btn-w` / `--btn-radius` | `2px` / `0px` | `[data-button="thin"]`：`1px` / `0px`；`"round"`：`1px` / `8px` |
| 密度预设 | `--gap` / `--row-y` / `--poster-min` | `16px` / `16px` / `108px` | `"tight"`：`10px` / `10px` / `92px`；`"loose"`：`22px` / `22px` / `132px` |

- **背景运行时变量**（仅当启用背景图时由 `appearance.ts` 写到 `<html>` 并由 `web/src/components/layout/AppShell.vue` 消费）：`--bg-image`、`--bg-size`（`cover` 或 `240px`）、`--sheet`（`90%–100%`），配合 `[data-bg="plain"|"image"]`。

### 3. 组件、样式与安全约定

- 全部 `.vue` 使用 `<script setup lang="ts">`，组件局部样式优先 `<style scoped>`，跨页样式放 `web/src/styles/*.css` 并由 `web/src/main.ts` 导入；全局reset 与基础类（`.meta`、`.kicker`、`.stamp`）在 `web/src/styles/base.css`。
- 非阅读器页面的颜色必须使用令牌或 `color-mix(in srgb, var(...) ...)`，禁止写死十六进制色；按钮边框与圆角用 `var(--btn-w)` / `var(--btn-radius)`，布局间距与海报网格用 `var(--gap)` / `var(--row-y)` / `var(--poster-min)`。
- `[data-button]` 与 `[data-density]` 选择器**只允许**修改 5 个预设变量与触屏 `min-height`，由 `web/src/lib/tokens.test.ts` 在单测中强校验。
- 禁止对主题包字段或用户输入使用 `v-html` 或拼接 CSS；导入确认弹窗绝不预加载 `theme.*.backgroundUrl`（`web/src/components/me/ThemeImport.vue`）。

### 4. 接口层约定（`web/src/api/`）

- `web/src/api/client.ts`：统一封装 `api<T>(path, options)`（`credentials: 'same-origin'`，支持 `json` / `form`），非 2xx 抛 `ApiError`，`401` 触发 `notifySessionExpired()`。主题包接口另走 `web/src/api/themes.ts` 并抛保留 `code` / `issues` / `currentVersion` 的 `ThemeApiError`。
- **路径划分**：`/api/v1/*`、`/api/v2/*` 保持与上游 Komga 1.30.1 同形（`books.ts`、`series.ts`、`libraries.ts`、`clientSettings.ts`、`users.ts`）；自有能力放 `/api/rr/v1/*`（`personal.ts`、`themes.ts`、`creators.ts`、`doujin.ts`、`novel.ts`、`adminCheckup.ts` 等）；外站代理放 `/api/ext/*`（`ext.ts`）；实时事件用 `subscribeEvents()` 订阅 `/sse/v1/events`（`web/src/api/sse.ts`）。

### 5. 路由、状态与国际化

- **路由**（`web/src/router.ts`、`web/src/App.vue`）：`createWebHistory()`。`meta.public`（`/login`、`/setup`）仅应用全站主题配色；`meta.immersive`（三个阅读器）挂起全站外观；`meta.admin` 校验 `ADMIN` 角色；`meta.novel` 受 `novelEnabled` 控制。`beforeEach` 按 `/api/v1/claim` → 公开页 → `/api/v2/users/me` → `loadNovelFeatures()` 顺序执行；`afterEach` 调用 `setAppearanceRouteMode`。
- **状态管理**：不使用外部 store，采用模块级 `ref`/`shallowRef` + `readonly()` 暴露：
  - 用户与认领：`currentUser`（`web/src/router.ts`）。
  - 个人偏好：`web/src/lib/room-preferences.ts`（`theme`、`localizedTitles`、`hideRead`、`motion`、`appearance`；保存外观会串行等待进行中的偏好写入）。
  - 客户端设置与书库：`web/src/lib/client-settings.ts`（同步 `data-poster-stretch`、`data-blur-unread` 与 `rr.appearance`）。
  - 主题包：`web/src/lib/themes.ts`（拉取 `/api/rr/v1/themes` 时逐条用 `validateThemePack` 复验；未登录调 `loadPublicSiteTheme()`）。
  - 外观运行时与首帧防闪：`web/src/lib/appearance.ts`、`web/src/styles/theme.ts`、`web/index.html`；外观页三份数据源未就绪或读取失败时锁定编辑防空值覆盖（`web/src/components/me/MeAppearance.vue`）。
- **国际化**（`web/src/i18n/index.ts`、`web/src/i18n/zh.ts`）：短文案集中放 `zh`，通过带参数类型校验的 `t(key, params?)` 取用；服务端英文错误放 `zhErrors` 由 `translatedError()` 映射。

### 6. 可访问性（A11y）

- 焦点样式：`web/src/styles/base.css` 全局 `:focus-visible { outline: 2px solid var(--focus); outline-offset: 3px; }`。
- 减动效：`web/src/styles/tokens.css` 响应 `@media (prefers-reduced-motion: reduce)`；`web/src/styles/base.css` 以 `[data-no-motion]` 关闭动画与平滑滚动。
- 触屏热区：各样式文件在 `@media (pointer: coarse)` 下将按钮及 `[data-density="tight"]` 热区设为 `min-height: 44px`（`web/src/lib/tokens.test.ts` 校验）。
- 语义与键盘：错误提示用 `role="alert"`，加载/状态用 `role="status"` 或 `aria-live="polite"`；分段选项用 `role="radiogroup"` + `role="radio"` + `aria-checked` + 方向键切换；弹窗用原生 `<dialog>` 并在内闭环 `Tab` / `Shift+Tab`、关闭恢复触发元素焦点（`web/src/components/me/ThemeImport.vue`）。

### 7. 8 个验收视口、构建与服务端加载

- **8 个验收视口**（`web/playwright.config.ts`）：`1440×900`、`1024×768`、`390×844`（`hasTouch: true`）、`360×640`（`hasTouch: true`）各配 `light` 与 `dark`，串行 `workers: 1`、使用本机 Chrome。`web/e2e/server.ts` 每次拉起独立临时端口 `target/debug/komga-server` 并调用 `tests/fixtures/generate.py` 建合成书库。
- **开发联调**：`cd web && npm run dev`（`web/vite.config.ts` 将 `/api`、`/opds`、`/sse`、`/oauth2`、`/login/oauth2` 代理至 `http://127.0.0.1:25620`）。
- **构建与测试**：
  - 构建前端：`cd web && npm ci && npm run build`（执行 `vue-tsc --noEmit && vite build`，产物输出至 `web/dist`）。
  - 单元测试：`cd web && npm run test:unit`（`node --test src/lib/*.test.ts`）。
  - 专项 E2E：`cd web && KOMGA_RS_VIPS_LIBRARY=<libvips> KOMGA_RS_PDFIUM_LIBRARY=<libpdfium> npx playwright test e2e/<spec>.spec.ts`（需设置两项动态库环境变量；全量 `npm run test:e2e` 仅在合并前运行）。
- **服务端加载方式**：`komga-server` **并未**将 `web/dist` 嵌进 Rust 二进制，而是由 `crates/server/src/static_files.rs` 在运行时读取 `KOMGA_RS_WEB_DIST_DIR`（默认 `./web/dist`，见 `crates/core/src/config.rs`；`/assets/*` 带 `immutable`，`index.html` 与 SPA 回退带 `no-store`）。`Dockerfile` 多阶段构建将 `web/dist` 复制到 `/app/web/dist` 并设 `KOMGA_RS_WEB_DIST_DIR=/app/web/dist`。本地只改前端时重新 `npm run build` 即可生效；改动 Rust 时需重新 `CARGO_INCREMENTAL=0 cargo build --locked -p komga-server`。

### 8. 不可触碰的红线

1. **三个阅读器外观不许跟主题变**：`web/src/lib/tokens.test.ts` 锁定了 15 个文件（`web/src/styles/{reader,epub-reader,novel-reader}.css`、`web/src/pages/{Reader,ReaderEpub,NovelReader}.vue`、`web/src/components/reader/{ReaderChrome,ReaderHelpDialog,ReaderImage,ReaderPanel,EpubDrawer,EpubSelectionBar,EpubTocTree,EpubTypographyPane}.vue`、`web/src/components/novel/NovelReaderDrawer.vue`），禁止引入 M9 令牌或 `data-button`/`data-density`。
2. **兼容协议形状不变**：`/api/v1/*`、`/api/v2/*`、`/opds/*`、`/koreader/*`、`/sse/v1/events` 及 `web/src/api/clientSettings.ts` 既有 `webui.*` 键名与值格式不可破坏。
3. **禁止私加依赖与放开注入**：不修改 `web/package.json` 第三方依赖，不开放自定义 CSS 或脚本注入。
