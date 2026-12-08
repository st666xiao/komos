# 从 Komga 迁移 OAuth2 登录

把旧 `application.yml` 的 `spring.security.oauth2.client.registration.<id>` 迁为一个 `[[oauth2.providers]]`。注册名对应 `id`，`client-name` 对应 `name`，`client-id` 对应 `client_id`，`scope` 对应 `scopes` 字符串数组。旧配置用 `provider` 引用的 `spring.security.oauth2.client.provider.<名称>.issuer-uri` 对应 OIDC 的 `issuer`。GitHub 使用内置端点，推荐包含 `user:email` scope。

```toml
[oauth2]
public_url = "https://komga.example.invalid"
oauth2_account_creation = false
oidc_email_verification = true

[[oauth2.providers]]
id = "example-oidc"
name = "示例 OIDC"
type = "oidc"
client_id = "<客户端 ID>"
issuer = "https://identity.example.invalid"
scopes = ["openid", "email"]

[[oauth2.providers]]
id = "github"
name = "GitHub"
type = "github"
client_id = "<客户端 ID>"
scopes = ["user:email"]

[auth]
cookie_secure = true
# trusted_proxies = ["<反代 CIDR>"]
```

- `public_url` 填浏览器访问的对外源（协议、主机和可选端口）。回调地址为 `<public_url>/login/oauth2/code/<id>`，在提供方的应用设置中登记。线上使用 HTTPS。HTTP 仅允许回环地址，用于本机运行和合成测试。
- 每个提供方用 `KOMGA_RS_OAUTH2_<ID>_CLIENT_SECRET` 或 `KOMGA_RS_OAUTH2_<ID>_CLIENT_SECRET_FILE` 提供密钥，二选一。把 ID 转成大写，并把连字符换成下划线，例如 `example-oidc` 对应 `EXAMPLE_OIDC`。文件只保存密钥一行，交由服务进程读取。旧 YAML 的 `client-secret` 从部署环境或密钥文件迁入。
- `KOMGA_RS_OAUTH2_ACCOUNT_CREATION` 与 `KOMGA_RS_OIDC_EMAIL_VERIFICATION` 可覆盖 TOML 开关。建号默认为关闭，OIDC 邮箱验证默认为开启。OIDC 的账号依据提供方返回的邮箱匹配。
- 提供方未配置时，登录页的提供方列表为空。
