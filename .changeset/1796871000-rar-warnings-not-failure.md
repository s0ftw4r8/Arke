---
default: patch
---

Extracting a RAR archive through Windows' own tar no longer fails when tar only warns about entries it passed on whole, and when Arke can't read the stream, the message says where it broke instead of listing tar's warnings

<!-- zh-TW -->
透過 Windows 內建 tar 解壓 RAR 時，tar 只是對完整送出的項目發出警告，不會再被當成失敗；Arke 讀不了串流時，訊息會說明斷在哪裡，不再只列出 tar 的警告

<!-- zh-CN -->
通过 Windows 自带 tar 解压 RAR 时，tar 只是对完整送出的条目发出警告，不会再被当成失败；Arke 读不了数据流时，消息会说明断在哪里，不再只列出 tar 的警告
