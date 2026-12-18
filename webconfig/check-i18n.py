#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (c) 2026 Derek Reynolds
"""校验配置页的中文翻译覆盖率：页面里每个 data-i18n* slug 都必须在字典里。

用法（在 webconfig/ 目录）：
    python3 render.py && python3 check-i18n.py

退出码 1 表示有 slug 缺翻译 —— 那就是页面上会露出英文的地方。
"""
import re
import sys
from pathlib import Path

HERE = Path(__file__).parent
PAGE = HERE / "config-unpacked.htm"
I18N = HERE / "templates" / "i18n.js"

ATTRS = ("data-i18n", "data-i18n-title", "data-i18n-arm", "data-i18n-aria",
         "data-i18n-ph", "data-i18n-opt")


def dict_keys(text):
    return set(re.findall(r'^\s{4}"([a-z]+:[^"]+)":', text, re.M))


def slugs(html):
    found = {}
    for attr in ATTRS:
        for value in re.findall(r'%s="([^"]+)"' % attr, html):
            if "{{" in value or "{%" in value or "<" in value:   # 占位/文档示例
                continue
            if re.fullmatch(r"o:\d+", value):                    # 纯数字选项无需翻译
                continue
            found.setdefault(value, set()).add(attr)
    # JS 里用到的 slug：I18N.t('x:y', ...)
    for value in re.findall(r"I18N\.t\('([a-z]+:[^']+)'", html):
        found.setdefault(value, set()).add("I18N.t")
    # 拼接型 slug（o:{{v}} 这类）在渲染后是具体值，上面已覆盖
    return found


def main():
    if not PAGE.exists():
        sys.exit("缺少 config-unpacked.htm，先跑 python3 render.py")
    html = PAGE.read_text(encoding="utf-8")
    keys = dict_keys(I18N.read_text(encoding="utf-8"))
    used = slugs(html)

    def satisfied(slug):
        # 动态拼接的 slug（如 'desk:output' + letter）按前缀判断
        return slug in keys or any(k.startswith(slug) for k in keys)

    missing = sorted(k for k in used if not satisfied(k))
    unused = sorted(keys - set(used))

    print(f"页面 slug: {len(used)}  字典条目: {len(keys)}  缺翻译: {len(missing)}  未使用: {len(unused)}")
    if missing:
        print("\n缺翻译（页面上会显示英文）：")
        for k in missing:
            print("  ", k, " ←", ", ".join(sorted(used[k])))
    if unused:
        print("\n字典里没被引用（可清理）：")
        for k in unused:
            print("  ", k)
    return 1 if missing else 0


if __name__ == "__main__":
    sys.exit(main())
