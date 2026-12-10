# Komos 品牌资产

打开 `preview.html` 能一次看到全部文件在浅色、深色底上的样子。

## 图形标和字标

- **图形标**：一张墨页，左下角翻起，露出朱红页背和下面的纸。左下翻是日漫从右往左读时的翻页手势。翻角靠折线一侧的深朱网点，是漫画里画阴影的办法。
- **字标**：大写 `KOMOS`，Fredoka SemiBold，字距 +0.06em，已转成路径。圆体，和图形标的圆角、卷起的纸角同一种软硬。

## 文件

| 文件 | 用途 |
|---|---|
| `logo-mark.svg` | 图形标（浅色底用），64 以上的尺寸 |
| `svg/logo-mark-dark.svg` | 图形标（深色底用） |
| `svg/logo-mark-small.svg` / `-small-dark.svg` | 32px 及以下用：不画网点，其余相同 |
| `logo-mono.svg` | 单色，填充是 `currentColor`，嵌进网页时跟随文字颜色 |
| `logo-horizontal-light.svg` / `-dark.svg` | 横排组合（README、网页头） |
| `svg/logo-stacked-light.svg` / `-dark.svg` | 竖排组合 |
| `svg/logo-wordmark-light.svg` / `-dark.svg` | 只有字 |
| `favicon.svg` | 浏览器标签，跟随系统深浅色 |
| `favicon.ico` | 16 + 32 + 48，老浏览器 |
| `apple-touch-icon.png` | 180×180，不透明原稿纸底 |
| `icon-192.png` / `icon-512.png` | PWA 图标，透明底 |
| `icon-512-maskable.png` | PWA maskable，图形标占 60%，在中间 80% 的安全区里 |
| `png/` | 其他尺寸的 PNG：图形标 16–1024，横排组合宽 1200 |
| `social-preview.png` | 1280×640，GitHub 仓库的社交预览图（Settings → Social preview 上传） |

## 颜色

| | 浅色 | 深色 |
|---|---|---|
| 底页（翻开露出的纸） | `#fbf7ee` | `#241f19` |
| 主页 | `#1c1c1c` | `#e8e0cd` |
| 朱背 | `#d9382c` | `#e04536` |
| 网点 | `#a82319` | `#b0261b` |
| 翻角下的影 | `#000000` 28% | `#5a4c3c` 35% |
| 字 | `#1c1c1c` | `#e8e0cd` |

## 使用

- 四周留白至少是图形标宽度的 1/4。
- 图形标小于 32px 时用 `small` 版；横排组合高度不要小于 24px。
- 不要翻转或旋转：翻角在左下是有意的，翻到右上就成了普通文档图标。
- 不要给图形标加别的元素，也不要把朱红换成别的颜色。

## 重新生成

```bash
python3 assets/brand/build.py --png
```

- 社交预览图另用 `python3 assets/brand/social.py` 生成；说明文字用系统字体（PingFang SC / Avenir Next），换机器重画字形可能略有不同。
- 只写 SVG 时不需要任何依赖。加 `--png` 会用本机的 Google Chrome 无头截图，再用 Pillow 缩放，并打包成 `favicon.ico`。
- 字标轮廓存在 `src/komos-fredoka-semibold.json` 里。改字距或排版只需要改 `build.py`，不用字体文件。
- 要换字或换字重，就重新提取轮廓（macOS 自带 swift 和 CoreText，不用另装软件）：

  ```bash
  curl -fLo Fredoka.ttf 'https://github.com/google/fonts/raw/main/ofl/fredoka/Fredoka%5Bwdth,wght%5D.ttf'
  swift assets/brand/src/glyphs.swift Fredoka.ttf 600 KOMOS > assets/brand/src/komos-fredoka-semibold.json
  ```

## 出处和许可

- 图形标的形取自 Gemini 提的「墨页・朱背」方向稿。扁平画法、网点和整套导出由 Claude Opus 完成。
- 字标轮廓来自 **Fredoka**，Copyright 2016 The Fredoka Project Authors（https://github.com/hafontia/Fredoka-One），使用 [SIL Open Font License 1.1](https://openfontlicense.org)。OFL 允许把字形转成路径后嵌入作品，这里没有分发字体文件本身。
- 这些图形和项目代码一样，随仓库按 MIT 许可证发布。
