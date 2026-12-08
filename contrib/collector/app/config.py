"""运行时配置：全部走环境变量，带合理默认值。"""
import os

BASE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DATA_DIR = os.environ.get("DATA_DIR", os.path.join(BASE_DIR, "data"))
DB_PATH = os.path.join(DATA_DIR, "ehentai.sqlite")

# ---- 站点 ----
# 可选 ExHentai：EH_COOKIES="ipb_member_id=...; ipb_pass_hash=...; igneous=..."
# Cookie 只从环境变量读，不写入任何文件。配了 Cookie 且 EH_SITE 指向 exhentai 才会用。
EH_COOKIES = os.environ.get("EH_COOKIES", "")
EH_SITE = os.environ.get("EH_SITE", "https://e-hentai.org").rstrip("/")
EH_API = os.environ.get("EH_API", "https://api.e-hentai.org/api.php")
USER_AGENT = os.environ.get(
    "EH_USER_AGENT",
    "KomgaReadingRoom/2.0 (personal use; metadata only)",
)

# ---- 限流 / 超时 ----
REQUEST_INTERVAL = float(os.environ.get("EH_REQUEST_INTERVAL", "2.0"))
REQUEST_TIMEOUT = float(os.environ.get("EH_REQUEST_TIMEOUT", "20"))

# ---- 闲时后台配对 ----
IDLE_MATCH = os.environ.get("IDLE_MATCH", "on").strip().lower() not in {"off", "false", "0", "no", "none"}
IDLE_MATCH_WINDOW = os.environ.get("IDLE_MATCH_WINDOW", "01-09").strip()
IDLE_MATCH_UTC_OFFSET = int(os.environ.get("IDLE_MATCH_UTC_OFFSET", "8"))
IDLE_MATCH_INTERVAL = float(os.environ.get("IDLE_MATCH_INTERVAL", "60"))
IDLE_MATCH_DAILY_MAX = int(os.environ.get("IDLE_MATCH_DAILY_MAX", "500"))

# ---- 封面自动配对（仅在配置 Komga API key 时启用） ----
KOMGA_BASE_URL = os.environ.get("KOMGA_BASE_URL", "http://127.0.0.1:25600").rstrip("/")
KOMGA_API_KEY = os.environ.get("KOMGA_API_KEY", "")
COVER_MATCH_MAX = int(os.environ.get("COVER_MATCH_MAX", "10"))
COVER_MARGIN = int(os.environ.get("COVER_MARGIN", "6"))
COVER_CACHE_TTL = int(os.environ.get("COVER_CACHE_TTL", str(30 * 86400)))      # 「比对过但不匹配」的长缓存
COVER_RETRY_TTL = int(os.environ.get("COVER_RETRY_TTL", "3600"))               # 瞬时失败（取图/解码失败）的短缓存
COVER_MAX_PIXELS = 25_000_000                                                  # 超过则拒绝解码
COVER_MAX_LOCAL_BYTES = 5 * 1024 * 1024                                        # Komga 缩略图响应上限

# ---- 缓存 ----
CACHE_TTL = int(os.environ.get("EH_CACHE_TTL", str(12 * 3600)))           # gdata 元数据
PAGE_CACHE_TTL = int(os.environ.get("EH_PAGE_CACHE_TTL", str(24 * 3600)))  # 评论/收藏数

# ---- 匹配 ----
AUTO_BIND_THRESHOLD = float(os.environ.get("EH_AUTO_BIND_THRESHOLD", "0.80"))  # ≥ 自动绑定
REVIEW_THRESHOLD = float(os.environ.get("EH_REVIEW_THRESHOLD", "0.55"))        # ≥ 列为待确认候选
MAX_QUERIES = int(os.environ.get("EH_MAX_QUERIES", "4"))       # 每次匹配最多几条搜索词
SEARCH_PAGES = int(os.environ.get("EH_SEARCH_PAGES", "0"))     # 每条搜索词额外翻几页
REVIEW_CANDIDATES = int(os.environ.get("EH_REVIEW_CANDIDATES", "5"))

# ---- 标签中文库（EhTagTranslation） ----
TAGDB_URL = os.environ.get(
    "EH_TAGDB_URL",
    "https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json.gz",
)
TAGDB_REFRESH_DAYS = int(os.environ.get("EH_TAGDB_REFRESH_DAYS", "7"))
# 面板里直接显示的命名空间，其余折叠为「更多标签」
CORE_NAMESPACES = set(
    os.environ.get("EH_CORE_NAMESPACES", "language,artist,group,parody,character,other").split(",")
)

CORS_ORIGINS = [o.strip() for o in os.environ.get("EH_CORS_ORIGINS", "*").split(",") if o.strip()]

# ---- Bangumi（商业漫画，按系列匹配） ----
# 令牌可选：不带也能搜，只是搜不到 R18。只从环境变量读，不写入任何文件。
BGM_TOKEN = os.environ.get("BGM_TOKEN", "")
BGM_API = os.environ.get("BGM_API", "https://api.bgm.tv").rstrip("/")
BGM_REQUEST_INTERVAL = float(os.environ.get("BGM_REQUEST_INTERVAL", "1.0"))
BGM_CACHE_TTL = int(os.environ.get("BGM_CACHE_TTL", str(7 * 86400)))

# ---- DLsite（同人志 / 商业漫画的简介、发售日、中文题材） ----
DLSITE_REQUEST_INTERVAL = float(os.environ.get("DLSITE_REQUEST_INTERVAL", "1.5"))
DLSITE_CACHE_TTL = int(os.environ.get("DLSITE_CACHE_TTL", str(7 * 86400)))

# ---- 中文名机器翻译 ----
TITLE_MT = os.environ.get("TITLE_MT", "google").strip().lower()
TITLE_MT_URL = os.environ.get(
    "TITLE_MT_URL",
    "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl=zh-CN&dt=t&q=",
)
# 这些值（不区分大小写）表示关闭机翻；其余值（含 google）均为开启。
TITLE_MT_OFF_VALUES = frozenset({"off", "false", "0", "none", "no"})
TITLE_MT_INTERVAL = 3.0          # 两次请求的最小间隔（秒）
TITLE_MT_IDLE_INTERVAL = 30.0    # 队列为空时后台线程的休眠（秒）
TITLE_MT_PAUSE_SECONDS = 3600
TITLE_MT_MAX_ATTEMPTS = 3        # 同一原文失败 3 次后放弃（gave_up）
TITLE_MT_BACKOFF_BASE = 60       # 失败后的退避：BASE * 2^(次数-1) 秒


# 馆藏榜评分刷新（rating_refresh.py）
RATING_REFRESH = os.environ.get("RATING_REFRESH", "on").strip().lower() not in {"off", "false", "0", "no", "none"}
RATING_REFRESH_AGE = int(os.environ.get("RATING_REFRESH_AGE", str(20 * 3600)))           # 超过这么久没更新就重拉
RATING_REFRESH_BATCH_PAUSE = float(os.environ.get("RATING_REFRESH_BATCH_PAUSE", "3"))  # 批与批之间额外歇几秒
RATING_REFRESH_IDLE_SLEEP = int(os.environ.get("RATING_REFRESH_IDLE_SLEEP", "1800"))    # 没活时多久再看一次
