# 写一个源插件

接口 `wit/source.wit`（`rr:source@0.1.0`），清单规则 `docs/progress/PLAN-M8.md` §2，可照抄的模板 `sdk/rust`、`sdk/ts`（两份行为相同，连测试用的假站）。仓库只发 `.wasm`，编译成机器码由服务器自己做，`.cwasm` 一律不收。

## 沙箱里有什么

只有 `rr:source` 的宿主函数：联网（只到清单声明的域名）、HTML 取数、摘要 / AES、编码、日志 / 等待 / 时间 / 随机数、两种存储。没有文件、环境变量、套接字、WASI。

- **每次调用都是新实例**，全局变量不保留。要留东西用 `host-storage`（明文，要 `permissions.storage`）或 `host-secrets`（加密，要 `permissions.secrets`；服务器没配密钥时写入报 `denied`）。
- Cookie 由宿主按插件分开管，插件不能自己设 `Cookie`、`Host`、`Content-Length`、`Connection`、`Transfer-Encoding`、`Proxy-*`。
- 默认 32 MiB 内存、20 秒、30 个请求（重定向也算）、单个响应 8 MiB、一次调用合计 32 MiB。清单可以要更多，管理员安装时会看到。
- 图片不要在插件里下载。`get-pages` 只返回地址、请求头和拼图表，下载、拼接、缓存都在宿主。
- `rows` 一次取齐一组字段，比 `texts` + `attrs` 分开取稳（缺一个字段不会错位），也快。
- 同时最多开 4 个 HTML 文档，用完放掉。

## Rust

要 rustup 的 `wasm32-unknown-unknown` 和 `jco` 1.43.0：

```bash
cargo build --release --target wasm32-unknown-unknown
jco new target/wasm32-unknown-unknown/release/rr_source_template.wasm -o source.wasm
```

## TypeScript

用 componentize-qjs（QuickJS 打进组件，约 1 MB）：

```bash
npm i && npm run build
```

- 宿主返回的错误是异常，载荷在 `e.payload`（`{ tag, val }`）。自己报错要抛同样形状的对象，抛别的会变成崩溃。
- `u64` / `s64` 是 `BigInt`；可空字段用 `undefined`；枚举是短横线字符串（`'right-to-left'`）。
- 没有 `TextDecoder`、`atob`、`fetch`、定时器，用 `host-encoding`、`host-http`、`host-env.sleep`。
- 文档对象用完调 `[Symbol.dispose]()`。
