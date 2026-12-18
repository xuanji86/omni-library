# 界面测试样本

这些文件由旧版界面测试的生成器离线创建，均为虚构数据。Playwright 每次复制到临时目录使用，无需 Python。

- `example.epub` 由 `test_collection_port.epub()` 生成，书名为 Stone Roads，语言为英语。
- `note.pdf` 由 pypdf 生成，只有一张 300 × 400 的空白页。标题为 Ocean Notes，作者为 A. Lin，缺少语言信息，导入时须手动选择。
- `test.stcatalog` 由 `test_collection_port.snapshot()` 生成，含一条 Stone Roads 书目及其别名和译名。仅对 ZIP 成员重新压缩，保留原始 SQLite 和清单校验值。
