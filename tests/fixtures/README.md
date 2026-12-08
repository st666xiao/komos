# M2a 合成书库

用 Python 3 标准库生成。每次使用一个新目录。生成器会拒绝覆盖已有的 root 或 expected.json。

```sh
python3 tests/fixtures/generate.py target/m2a/fixture
python3 tests/fixtures/selftest.py target/m2a/fixture
cargo test -p komga-archive --test fixture
cargo test -p komga-scanner --test golden
```

期望清单的路径相对于生成目录，书库根为 root/。series 和 books 述及应可见的记录，pages 是严格有序的页名清单，重复名字保留。metadata 是需要转换的 ComicInfo 输入字段。unreadable 列出被跳过的节点，Series_Locked 保存为 mode 000，自检会短暂恢复访问以验证里面的合成书，然后重新关闭。结束后可先对该目录 chmod 700，再清理生成物。

场景包括深层目录、父子目录分别含书、空目录、非书文件、单行本、排除和隐藏、AppleDouble、目录环、文件链接和拒绝访问。归档覆盖 UTF-8 Bit 11、CP437、Shift-JIS、GBK、Big5、Unicode Path CRC 与优先级、ASCII 自然序、全角数字、重名、子目录、非图片、坏 CRC、无图片、零字节、错误格式和强制 ZIP64。也覆盖正常、部分与畸形 ComicInfo，以及两种系列旁路封面。
