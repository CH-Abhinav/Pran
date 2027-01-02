#!/usr/bin/env python3
"""Zero-dependency static HTML builder for The Pran Book (web/book/)
plus auto-generator for web/llms.txt (<3 KB) and web/llms-full.txt.
"""

from __future__ import annotations

import html
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BOOK_SRC = ROOT / "book" / "src"
OUT_BOOK = ROOT / "web" / "book"
STDLIB_DIR = ROOT / "stdlib"
WEB_DIR = ROOT / "web"

PRAN_KEYWORDS = {
    "fun", "pfun", "struct", "soa", "enum", "impl", "match", "if", "else",
    "while", "for", "const", "in", "mut", "let", "var", "return", "break",
    "continue", "defer", "loop", "pub", "use", "as", "extern", "guarantee",
    "true", "false", "Some", "None", "Ok", "Err", "new", "self",
}
PRAN_TYPES = {
    "i32", "i64", "u32", "f32", "f64", "bool", "str", "ptr", "void",
    "Slice", "Slab", "Bucket", "Option", "Result", "VecI64", "VecF64",
    "FlatMap", "StrBuf", "Rng", "RingBuf", "Pool", "Mutex", "Channel",
}
SHELL_CMDS = {"curl", "irm", "pran", "pranc", "cd", "cargo", "python", "python3", "bash", "git"}

TOKEN_RE = re.compile(
    r'(//[^\n]*|r"[^"]*"|"(?:\\.|[^"\\])*"|@[a-z_]+|\b[A-Za-z_][A-Za-z0-9_]*\b|\b\d+(?:\.\d+)?(?:f32|f64)?\b)'
)


def highlight_code(code: str, lang: str) -> str:
    base_lang = lang.split(",")[0].strip().lower()
    if base_lang not in ("pran", "bash", "sh", "powershell", "json", "text"):
        return html.escape(code)
    if base_lang == "text":
        return html.escape(code)
    if base_lang == "json":
        out = []
        i = 0
        for m in re.finditer(r'("(?:\\.|[^"\\])*")(\s*:)?|\b(true|false|null)\b|(-?\d+(?:\.\d+)?)', code):
            out.append(html.escape(code[i:m.start()]))
            tok = m.group(0)
            if m.group(1):
                cls = "tok-attr" if m.group(2) else "tok-str"
                out.append(f'<span class="{cls}">{html.escape(m.group(1))}</span>{html.escape(m.group(2) or "")}')
            elif m.group(3):
                out.append(f'<span class="tok-kw">{html.escape(tok)}</span>')
            else:
                out.append(f'<span class="tok-num">{html.escape(tok)}</span>')
            i = m.end()
        out.append(html.escape(code[i:]))
        return "".join(out)
    if base_lang in ("bash", "sh", "powershell"):
        lines = []
        for line in code.splitlines():
            s = line.lstrip()
            if s.startswith("#"):
                lines.append(f'<span class="tok-cmt">{html.escape(line)}</span>')
            else:
                esc = html.escape(line)
                for cmd in sorted(SHELL_CMDS, key=len, reverse=True):
                    esc = re.sub(rf'(^|\s|\|\s*)({re.escape(cmd)})(?=\s|$)', rf'\1<span class="tok-kw">\2</span>', esc)
                lines.append(esc)
        return "\n".join(lines)

    out = []
    pos = 0
    for m in TOKEN_RE.finditer(code):
        out.append(html.escape(code[pos:m.start()]))
        tok = m.group(0)
        if tok.startswith("//"):
            out.append(f'<span class="tok-cmt">{html.escape(tok)}</span>')
        elif tok.startswith('"') or tok.startswith('r"'):
            out.append(f'<span class="tok-str">{html.escape(tok)}</span>')
        elif tok.startswith("@"):
            out.append(f'<span class="tok-attr">{html.escape(tok)}</span>')
        elif tok[0].isdigit():
            out.append(f'<span class="tok-num">{html.escape(tok)}</span>')
        elif tok in PRAN_KEYWORDS:
            out.append(f'<span class="tok-kw">{html.escape(tok)}</span>')
        elif tok in PRAN_TYPES:
            out.append(f'<span class="tok-ty">{html.escape(tok)}</span>')
        elif re.match(r'^E01\d\d$', tok):
            out.append(f'<span class="tok-err">{html.escape(tok)}</span>')
        else:
            out.append(html.escape(tok))
        pos = m.end()
    out.append(html.escape(code[pos:]))
    return "".join(out)


def clean_math(expr: str) -> str:
    rep = [
        (r"\text{", ""), (r"\mathrm{", ""), (r"\left", ""), (r"\right", ""),
        (r"\lfloor", "⌊"), (r"\rfloor", "⌋"), (r"\max", "max"), (r"\min", "min"),
        (r"\le", "≤"), (r"\ge", "≥"), (r"\cdot", "·"), (r"\times", "×"),
        (r"\Omega", "Ω"), (r"\phi", "φ"), (r"\theta", "θ"), (r"\lambda", "λ"),
        (r"\alpha", "α"), (r"\gamma", "γ"), (r"\rho", "ρ"), (r"\Delta", "Δ"),
        (r"\sqrt", "√"), (r"\qquad", "   "), (r"\ ", " "), (r"\!", ""),
    ]
    s = expr
    s = re.sub(r'\\frac\{([^}]+)\}\{([^}]+)\}', r'(\1)/(\2)', s)
    for k, v in rep:
        s = s.replace(k, v)
    s = s.replace("{", "").replace("}", "")
    return s.strip()


def format_inline(text: str) -> str:
    placeholders: list[str] = []

    def stash(h: str) -> str:
        idx = len(placeholders)
        placeholders.append(h)
        return f"\x00PH{idx}\x00"

    # Inline code first
    text = re.sub(r'`([^`]+)`', lambda m: stash(f'<code>{html.escape(m.group(1))}</code>'), text)
    # Inline math $...$ (avoid matching prices like \$100)
    text = re.sub(r'(?<!\\)\$([^$\n]+?)\$', lambda m: stash(f'<span class="math">{html.escape(clean_math(m.group(1)))}</span>'), text)
    # Links [label](url)
    def repl_link(m: re.Match[str]) -> str:
        label = m.group(1)
        url = m.group(2)
        if re.match(r'^[^:/#]+\.md(#.*)?$', url):
            url = re.sub(r'\.md(#|$)', r'.html\1', url)
        safe_label = html.escape(label).replace("`", "")
        return stash(f'<a href="{html.escape(url, quote=True)}">{safe_label}</a>')

    text = re.sub(r'\[([^\]]+)\]\(([^)]+)\)', repl_link, text)

    # Escape remainder
    text = html.escape(text)
    text = text.replace(r"\$", "$")
    # Bold & italic
    text = re.sub(r'\*\*([^*]+)\*\*', r'<strong>\1</strong>', text)
    text = re.sub(r'\*([^*]+)\*', r'<em>\1</em>', text)

    for idx, val in enumerate(placeholders):
        text = text.replace(f"\x00PH{idx}\x00", val)
    return text


def slugify(title: str) -> str:
    s = re.sub(r'`([^`]*)`', r'\1', title)
    s = re.sub(r'[^a-zA-Z0-9\s-]', '', s).strip().lower()
    return re.sub(r'[\s-]+', '-', s) or "section"


def markdown_to_html(md: str) -> tuple[str, list[tuple[int, str, str]], str]:
    lines = md.splitlines()
    out: list[str] = []
    toc: list[tuple[int, str, str]] = []
    plain_parts: list[str] = []
    i = 0
    n = len(lines)

    while i < n:
        line = lines[i]
        stripped = line.strip()

        # Fenced code block
        if stripped.startswith("```"):
            info = stripped[3:].strip()
            code_lines = []
            i += 1
            while i < n and not lines[i].strip().startswith("```"):
                code_lines.append(lines[i])
                i += 1
            i += 1
            code = "\n".join(code_lines)
            badge = ""
            if "compile_fail" in info:
                m = re.search(r'E01\d\d', info)
                code_tag = m.group(0) if m else "error"
                badge = f'<span class="code-badge badge-err">compile_fail · {code_tag}</span>'
            elif info.startswith("pran") and "ignore" not in info:
                badge = '<span class="code-badge badge-ok">pran check ✓</span>'
            elif info:
                label = html.escape(info.split(",")[0])
                badge = f'<span class="code-badge">{label}</span>'
            hl = highlight_code(code, info)
            out.append(
                f'<div class="code-wrap"><div class="code-bar">{badge}'
                f'<button class="copy-btn" type="button" onclick="copyCode(this)">Copy</button></div>'
                f'<pre><code>{hl}</code></pre></div>'
            )
            plain_parts.append(code)
            continue

        # Display math $$...$$
        if stripped.startswith("$$"):
            if stripped.endswith("$$") and len(stripped) > 4:
                expr = stripped[2:-2]
                i += 1
            else:
                mlines = []
                if len(stripped) > 2:
                    mlines.append(stripped[2:])
                i += 1
                while i < n and not lines[i].strip().endswith("$$"):
                    mlines.append(lines[i])
                    i += 1
                if i < n:
                    tail = lines[i].strip()[:-2]
                    if tail:
                        mlines.append(tail)
                    i += 1
                expr = " ".join(mlines)
            out.append(f'<div class="math-block">{html.escape(clean_math(expr))}</div>')
            continue

        if not stripped:
            i += 1
            continue

        # Horizontal rule
        if re.match(r'^---+$', stripped):
            out.append("<hr>")
            i += 1
            continue

        # Headings
        hm = re.match(r'^(#{1,4})\s+(.*)$', line)
        if hm:
            lvl = len(hm.group(1))
            raw_title = hm.group(2).strip()
            sid = slugify(raw_title)
            if lvl in (2, 3):
                toc.append((lvl, re.sub(r'[`*]', '', raw_title), sid))
            out.append(f'<h{lvl} id="{sid}"><a class="anchor" href="#{sid}">#</a>{format_inline(raw_title)}</h{lvl}>')
            plain_parts.append(raw_title)
            i += 1
            continue

        # Blockquote
        if stripped.startswith(">"):
            qlines = []
            while i < n and lines[i].strip().startswith(">"):
                qlines.append(lines[i].strip()[1:].lstrip())
                i += 1
            body = " ".join(qlines)
            out.append(f'<blockquote class="callout">{format_inline(body)}</blockquote>')
            plain_parts.append(body)
            continue

        # Table
        if "|" in line and i + 1 < n and re.match(r'^\s*\|?[\s:|-]+\|[\s:|-]*$', lines[i + 1]):
            def split_row(r: str) -> list[str]:
                r = r.strip()
                if r.startswith("|"):
                    r = r[1:]
                if r.endswith("|") and not r.endswith(r"\|"):
                    r = r[:-1]
                # Split on unescaped pipes only (preserve \| inside CLI tables/flags)
                return [c.replace(r"\|", "|").strip() for c in re.split(r'(?<!\\)\|', r)]

            headers = split_row(line)
            aligns = []
            for cell in split_row(lines[i + 1]):
                if cell.startswith(":") and cell.endswith(":"):
                    aligns.append("center")
                elif cell.endswith(":"):
                    aligns.append("right")
                else:
                    aligns.append("left")
            i += 2
            rows = []
            while i < n and "|" in lines[i] and lines[i].strip():
                rows.append(split_row(lines[i]))
                i += 1
            thead = "".join(
                f'<th style="text-align:{aligns[idx] if idx < len(aligns) else "left"}">{format_inline(h)}</th>'
                for idx, h in enumerate(headers)
            )
            tbody_rows = []
            for r in rows:
                tds = "".join(
                    f'<td style="text-align:{aligns[idx] if idx < len(aligns) else "left"}">{format_inline(c)}</td>'
                    for idx, c in enumerate(r)
                )
                tbody_rows.append(f"<tr>{tds}</tr>")
                plain_parts.append(" ".join(r))
            out.append(f'<div class="table-wrap"><table><thead><tr>{thead}</tr></thead><tbody>{"".join(tbody_rows)}</tbody></table></div>')
            continue

        # Unordered / Ordered list
        if re.match(r'^[-*]\s+', stripped) or re.match(r'^\d+\.\s+', stripped):
            ordered = bool(re.match(r'^\d+\.\s+', stripped))
            tag = "ol" if ordered else "ul"
            pat = r'^\d+\.\s+' if ordered else r'^[-*]\s+'
            items = []
            while i < n and re.match(pat, lines[i].strip()):
                item_txt = re.sub(pat, '', lines[i].strip())
                items.append(f"<li>{format_inline(item_txt)}</li>")
                plain_parts.append(item_txt)
                i += 1
            out.append(f"<{tag}>{''.join(items)}</{tag}>")
            continue

        # Paragraph
        plines = []
        while i < n:
            st = lines[i].strip()
            if not st or st.startswith("```") or st.startswith("#") or st.startswith(">") or st.startswith("$$") or re.match(r'^[-*]\s+', st) or re.match(r'^\d+\.\s+', st) or re.match(r'^---+$', st):
                break
            if "|" in lines[i] and i + 1 < n and re.match(r'^\s*\|?[\s:|-]+\|[\s:|-]*$', lines[i + 1]):
                break
            plines.append(st)
            i += 1
        para = " ".join(plines)
        out.append(f"<p>{format_inline(para)}</p>")
        plain_parts.append(para)

    return "\n".join(out), toc, re.sub(r'\s+', ' ', " ".join(plain_parts))


def parse_summary() -> tuple[list[tuple[str | None, list[tuple[str, str]]]], list[tuple[str, str]]]:
    summary_text = (BOOK_SRC / "SUMMARY.md").read_text(encoding="utf-8")
    sections: list[tuple[str | None, list[tuple[str, str]]]] = []
    flat: list[tuple[str, str]] = []
    cur_heading: str | None = None
    cur_items: list[tuple[str, str]] = []

    for line in summary_text.splitlines():
        s = line.strip()
        if not s:
            continue
        if s.startswith("# "):
            h = s[2:].strip()
            if h.lower() == "summary":
                continue
            if cur_items:
                sections.append((cur_heading, cur_items))
                cur_items = []
            cur_heading = h
            continue
        m = re.match(r'^(?:-\s+)?\[([^\]]+)\]\(([^)]+)\)$', s)
        if m:
            title, md_file = m.group(1), m.group(2)
            cur_items.append((title, md_file))
            flat.append((title, md_file))
    if cur_items:
        sections.append((cur_heading, cur_items))
    return sections, flat


BOOK_CSS = """
:root {
  --bg: #0B0D10;
  --panel: #12161C;
  --panel-2: #171C24;
  --border: #222833;
  --text: #ECEFF4;
  --muted: #8B95A5;
  --accent: #F59E0B;
  --accent-soft: rgba(245, 158, 11, 0.12);
  --emerald: #10B981;
  --coral: #EF4444;
  --mono: "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  --sans: "Inter", -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
}
:root.light {
  --bg: #F8FAFC;
  --panel: #FFFFFF;
  --panel-2: #F1F5F9;
  --border: #E2E8F0;
  --text: #0F172A;
  --muted: #475569;
  --accent: #B45309;
  --accent-soft: rgba(180, 83, 9, 0.1);
}
* { box-sizing: border-box; }
html { scroll-behavior: smooth; }
body {
  margin: 0; background: var(--bg); color: var(--text);
  font-family: var(--sans); line-height: 1.65; font-size: 16px;
}
.topbar {
  position: sticky; top: 0; z-index: 40; height: 56px;
  display: flex; align-items: center; justify-content: space-between; gap: 12px;
  padding: 0 20px; background: color-mix(in srgb, var(--bg) 92%, transparent);
  backdrop-filter: blur(8px); border-bottom: 1px solid var(--border);
}
.topbar-left { display: flex; align-items: center; gap: 12px; }
.brand { display: flex; align-items: center; gap: 8px; text-decoration: none; color: var(--text); font-weight: 700; letter-spacing: -0.02em; }
.brand-mark {
  display: inline-flex; width: 24px; height: 24px; align-items: center; justify-content: center;
  border-radius: 6px; background: var(--accent); color: #0B0D10; font-family: var(--mono); font-size: 13px; font-weight: 800;
}
.ver-pill {
  font-family: var(--mono); font-size: 11px; color: var(--accent);
  background: var(--accent-soft); border: 1px solid color-mix(in srgb, var(--accent) 35%, transparent);
  padding: 2px 7px; border-radius: 999px;
}
.topbar-right { display: flex; align-items: center; gap: 14px; }
.topbar-right a, .icon-btn {
  color: var(--muted); text-decoration: none; font-size: 13px; background: none; border: 0; cursor: pointer; font-family: var(--sans);
}
.topbar-right a:hover, .icon-btn:hover { color: var(--text); }
.menu-btn { display: none; border: 1px solid var(--border); border-radius: 6px; padding: 4px 8px; color: var(--text); background: var(--panel); cursor: pointer; }

.layout { display: grid; grid-template-columns: 276px minmax(0, 1fr) 220px; max-width: 1440px; margin: 0 auto; }
.sidebar {
  position: sticky; top: 56px; height: calc(100vh - 56px); overflow-y: auto;
  padding: 20px 16px 40px; border-right: 1px solid var(--border); background: var(--panel);
}
.search-box { margin-bottom: 16px; position: relative; }
.search-box input {
  width: 100%; padding: 8px 10px; border-radius: 8px; border: 1px solid var(--border);
  background: var(--bg); color: var(--text); font-family: var(--sans); font-size: 13px;
}
.search-box input:focus { outline: none; border-color: var(--accent); }
.search-results {
  position: absolute; left: 0; right: 0; top: 38px; z-index: 50; max-height: 320px; overflow-y: auto;
  background: var(--panel-2); border: 1px solid var(--border); border-radius: 8px; display: none;
  box-shadow: 0 12px 32px rgba(0,0,0,0.45);
}
.search-results a {
  display: block; padding: 8px 10px; text-decoration: none; color: var(--text); font-size: 12.5px;
  border-bottom: 1px solid var(--border);
}
.search-results a:hover { background: var(--accent-soft); }
.search-results small { display: block; color: var(--muted); font-size: 11px; margin-top: 2px; }
.nav-group { margin: 16px 0 6px; font-size: 11px; font-weight: 700; letter-spacing: 0.08em; text-transform: uppercase; color: var(--muted); padding-left: 8px; }
.nav-link {
  display: block; padding: 6px 10px; margin: 1px 0; border-radius: 6px;
  color: var(--muted); text-decoration: none; font-size: 13.5px; border-left: 2px solid transparent;
}
.nav-link:hover { color: var(--text); background: var(--panel-2); }
.nav-link.active { color: var(--accent); background: var(--accent-soft); border-left-color: var(--accent); font-weight: 600; }

main.content { padding: 36px 48px 72px; max-width: 860px; width: 100%; margin: 0 auto; min-width: 0; }
.toc-rail { position: sticky; top: 56px; height: calc(100vh - 56px); overflow-y: auto; padding: 32px 16px; border-left: 1px solid var(--border); }
.toc-title { font-size: 11px; text-transform: uppercase; letter-spacing: 0.08em; color: var(--muted); font-weight: 700; margin-bottom: 10px; }
.toc-rail a { display: block; color: var(--muted); text-decoration: none; font-size: 12.5px; padding: 4px 0; }
.toc-rail a.lvl-3 { padding-left: 12px; font-size: 12px; }
.toc-rail a:hover { color: var(--accent); }

h1 { font-size: 2rem; line-height: 1.2; letter-spacing: -0.025em; margin: 0 0 20px; border-bottom: 1px solid var(--border); padding-bottom: 14px; }
h2 { font-size: 1.38rem; letter-spacing: -0.015em; margin: 36px 0 12px; padding-top: 8px; }
h3 { font-size: 1.08rem; margin: 24px 0 8px; color: var(--text); }
.anchor { opacity: 0; color: var(--accent); text-decoration: none; margin-right: 6px; font-weight: 400; }
h1:hover .anchor, h2:hover .anchor, h3:hover .anchor { opacity: 1; }
p { margin: 0 0 14px; }
a { color: var(--accent); }
hr { border: 0; border-top: 1px solid var(--border); margin: 28px 0; }
ul, ol { margin: 0 0 16px 20px; padding: 0; }
li { margin-bottom: 6px; }
code {
  font-family: var(--mono); font-size: 0.88em; background: var(--panel-2);
  padding: 2px 5px; border-radius: 4px; border: 1px solid var(--border);
}
.code-wrap { margin: 16px 0 20px; border: 1px solid var(--border); border-radius: 10px; overflow: hidden; background: var(--panel); }
.code-bar {
  display: flex; align-items: center; justify-content: space-between;
  padding: 6px 12px; background: var(--panel-2); border-bottom: 1px solid var(--border);
}
.code-badge { font-family: var(--mono); font-size: 11px; color: var(--muted); }
.badge-ok { color: var(--emerald); }
.badge-err { color: var(--coral); }
.copy-btn {
  font-family: var(--mono); font-size: 11px; color: var(--muted); background: transparent;
  border: 1px solid var(--border); border-radius: 5px; padding: 2px 8px; cursor: pointer;
}
.copy-btn:hover { color: var(--text); border-color: var(--accent); }
pre { margin: 0; padding: 14px 16px; overflow-x: auto; font-family: var(--mono); font-size: 13px; line-height: 1.55; }
pre code { background: none; border: 0; padding: 0; font-size: inherit; }
.tok-kw { color: #F59E0B; font-weight: 500; }
.tok-ty { color: #60A5FA; }
.tok-str { color: #34D399; }
.tok-num { color: #C084FC; }
.tok-cmt { color: #6B7280; font-style: italic; }
.tok-attr { color: #FB7185; }
.tok-err { color: #EF4444; font-weight: 600; }
:root.light .tok-kw { color: #B45309; }
:root.light .tok-ty { color: #1D4ED8; }
:root.light .tok-str { color: #047857; }
:root.light .tok-num { color: #7E22CE; }

.table-wrap { overflow-x: auto; margin: 16px 0 22px; border: 1px solid var(--border); border-radius: 10px; }
table { width: 100%; border-collapse: collapse; font-size: 13.5px; font-variant-numeric: tabular-nums; }
th, td { padding: 9px 12px; border-bottom: 1px solid var(--border); vertical-align: top; }
th { background: var(--panel-2); color: var(--text); font-weight: 600; }
tr:last-child td { border-bottom: 0; }
blockquote.callout {
  margin: 16px 0 20px; padding: 12px 16px; border-left: 3px solid var(--accent);
  background: var(--accent-soft); border-radius: 0 8px 8px 0; font-size: 14.5px;
}
.math { font-family: var(--mono); font-size: 0.92em; color: var(--accent); }
.math-block {
  margin: 16px 0; padding: 12px 16px; background: var(--panel); border: 1px solid var(--border);
  border-radius: 8px; font-family: var(--mono); font-size: 13.5px; text-align: center; color: var(--text); overflow-x: auto;
}
.pager { display: flex; justify-content: space-between; gap: 12px; margin-top: 48px; padding-top: 20px; border-top: 1px solid var(--border); }
.pager a {
  display: block; flex: 1; padding: 12px 16px; border: 1px solid var(--border); border-radius: 10px;
  text-decoration: none; color: var(--text); background: var(--panel);
}
.pager a:hover { border-color: var(--accent); }
.pager small { display: block; font-size: 11px; color: var(--muted); text-transform: uppercase; letter-spacing: 0.06em; }
.pager a.next { text-align: right; }

@media (max-width: 1120px) {
  .layout { grid-template-columns: 256px minmax(0, 1fr); }
  .toc-rail { display: none; }
}
@media (max-width: 820px) {
  .menu-btn { display: inline-flex; }
  .layout { grid-template-columns: 1fr; }
  .sidebar {
    position: fixed; top: 56px; left: 0; bottom: 0; width: 280px; z-index: 45;
    transform: translateX(-100%); transition: transform 0.2s ease;
  }
  .sidebar.open { transform: translateX(0); }
  main.content { padding: 24px 18px 60px; }
}
@media print {
  .topbar, .sidebar, .toc-rail, .pager, .copy-btn { display: none !important; }
  .layout { display: block; }
  body { background: #fff; color: #000; }
}
"""

BOOK_JS = """
function copyCode(btn) {
  const code = btn.closest('.code-wrap').querySelector('pre code').innerText;
  navigator.clipboard.writeText(code).then(() => {
    const prev = btn.textContent;
    btn.textContent = 'Copied';
    setTimeout(() => { btn.textContent = prev; }, 1200);
  });
}
function toggleTheme() {
  document.documentElement.classList.toggle('light');
  localStorage.setItem('pran-book-theme', document.documentElement.classList.contains('light') ? 'light' : 'dark');
}
if (localStorage.getItem('pran-book-theme') === 'light') document.documentElement.classList.add('light');
function toggleMenu() {
  document.getElementById('sidebar').classList.toggle('open');
}
let searchIndex = null;
async function ensureIndex() {
  if (!searchIndex) {
    const r = await fetch('search_index.json');
    searchIndex = await r.json();
  }
  return searchIndex;
}
const input = document.getElementById('book-search');
const box = document.getElementById('search-results');
if (input && box) {
  input.addEventListener('input', async () => {
    const q = input.value.trim().toLowerCase();
    if (q.length < 2) { box.style.display = 'none'; return; }
    const idx = await ensureIndex();
    const hits = idx.filter(item => item.title.toLowerCase().includes(q) || item.text.toLowerCase().includes(q)).slice(0, 8);
    if (!hits.length) {
      box.innerHTML = '<div style="padding:10px;font-size:12px;color:var(--muted)">No matches</div>';
    } else {
      box.innerHTML = hits.map(h => {
        const p = h.text.toLowerCase().indexOf(q);
        const start = Math.max(0, p - 40);
        const snip = (p >= 0 ? h.text.slice(start, start + 110) : h.text.slice(0, 110)).replace(/</g, '&lt;');
        return `<a href="${h.href}"><strong>${h.title}</strong><small>${snip}...</small></a>`;
      }).join('');
    }
    box.style.display = 'block';
  });
  document.addEventListener('click', (e) => {
    if (!e.target.closest('.search-box')) box.style.display = 'none';
  });
}
document.addEventListener('keydown', (e) => {
  if (e.target.tagName === 'INPUT') return;
  if (e.key === 'ArrowLeft') { const p = document.querySelector('.pager a.prev'); if (p) location.href = p.href; }
  if (e.key === 'ArrowRight') { const n = document.querySelector('.pager a.next'); if (n) location.href = n.href; }
});
"""


def render_page(
    title: str,
    body_html: str,
    toc: list[tuple[int, str, str]],
    sections: list[tuple[str | None, list[tuple[str, str]]]],
    active_md: str,
    prev_item: tuple[str, str] | None,
    next_item: tuple[str, str] | None,
) -> str:
    nav_parts = []
    for heading, items in sections:
        if heading:
            nav_parts.append(f'<div class="nav-group">{html.escape(heading)}</div>')
        for label, md_file in items:
            href = md_file.replace(".md", ".html")
            cls = "nav-link active" if md_file == active_md else "nav-link"
            nav_parts.append(f'<a class="{cls}" href="{href}">{html.escape(label)}</a>')

    toc_html = "\n".join(
        f'<a class="lvl-{lvl}" href="#{sid}">{html.escape(lbl)}</a>' for lvl, lbl, sid in toc
    )
    prev_html = (
        f'<a class="prev" href="{prev_item[1].replace(".md", ".html")}"><small>← Previous</small>{html.escape(prev_item[0])}</a>'
        if prev_item else "<span></span>"
    )
    next_html = (
        f'<a class="next" href="{next_item[1].replace(".md", ".html")}"><small>Next →</small>{html.escape(next_item[0])}</a>'
        if next_item else "<span></span>"
    )

    return f"""<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>{html.escape(title)} — The Pran Book</title>
  <link rel="stylesheet" href="book.css">
</head>
<body>
  <header class="topbar">
    <div class="topbar-left">
      <button class="menu-btn" type="button" onclick="toggleMenu()">☰</button>
      <a class="brand" href="../index.html"><span class="brand-mark">P</span><span>Pran Book</span></a>
      <span class="ver-pill">v0.2.0</span>
    </div>
    <nav class="topbar-right">
      <a href="../index.html">Home</a>
      <a href="../llms-full.txt">llms-full.txt</a>
      <a href="https://github.com/CH-Abhinav/Pran">GitHub</a>
      <button class="icon-btn" type="button" onclick="toggleTheme()" title="Toggle theme">◐</button>
    </nav>
  </header>
  <div class="layout">
    <aside class="sidebar" id="sidebar">
      <div class="search-box">
        <input id="book-search" type="search" placeholder="Search The Pran Book...">
        <div id="search-results" class="search-results"></div>
      </div>
      {"".join(nav_parts)}
    </aside>
    <main class="content">
      {body_html}
      <div class="pager">{prev_html}{next_html}</div>
    </main>
    <aside class="toc-rail">
      <div class="toc-title">On this page</div>
      {toc_html}
    </aside>
  </div>
  <script src="book.js"></script>
</body>
</html>
"""


def extract_stdlib_api_summary() -> str:
    parts = ["## Exact Embedded Standard Library Signatures (Auto-Extracted from stdlib/)"]
    for tier in ("core", "std"):
        tier_dir = STDLIB_DIR / tier
        parts.append(f"\n### {tier}.* ({len(list(tier_dir.glob('*.pran')))} modules)")
        for path in sorted(tier_dir.glob("*.pran")):
            mod_name = f"{tier}.{path.stem}"
            sigs = []
            for line in path.read_text(encoding="utf-8").splitlines():
                s = line.strip()
                if s.startswith(("pfun", "fun ", "pub struct ", "new(")):
                    sigs.append(s.rstrip("{").strip())
            parts.append(f"- `{mod_name}`: " + "; ".join(f"`{sg}`" for sg in sigs))
    return "\n".join(parts)


def generate_llms_files(flat: list[tuple[str, str]]) -> tuple[int, int]:
    llms_txt = """# Pran v0.2.0 — Two-Tier Systems Programming Language

> GC ergonomics on the control plane (`fun`). Verified bare-metal zero-GC buckets on the data plane (`pfun`). One strongly typed verifiable IR (`PIR` / `PRAN_PIR_V1`) feeding LLVM AOT and Cranelift JIT, governed by mathematical adaptive tiering laws.

## Install (Zero Cargo, Zero GCC for JIT / check / fmt / lsp / serve / .pir)
- Linux / macOS: `curl -fsSL https://ch-abhinav.github.io/Pran/install.sh | sh`
- Windows PowerShell: `irm https://ch-abhinav.github.io/Pran/install.ps1 | iex`
- Windows GUI Installer: `https://github.com/CH-Abhinav/Pran/releases/latest` (`pran-v0.2.0-x86_64-windows-setup.exe`)

## Docs & AI Context
- Full single-file AI coding context: https://ch-abhinav.github.io/Pran/llms-full.txt
- The Pran Book (15 chapters): https://ch-abhinav.github.io/Pran/book/index.html
- Repository & Issues: https://github.com/CH-Abhinav/Pran
- Agent verification loop: write `.pran` -> run `pran check <file> --json` -> apply `fix` -> run `pran run <file> --bundle=jit-nogc`

## Key Chapters
- [Introduction](https://ch-abhinav.github.io/Pran/book/00_introduction.html)
- [Getting Started & CLI](https://ch-abhinav.github.io/Pran/book/01_getting_started.html)
- [fun and pfun: Zero-Lifetime Design](https://ch-abhinav.github.io/Pran/book/05_fun_and_pfun.html)
- [Soundness & Error Index E0101-E0112](https://ch-abhinav.github.io/Pran/book/07_soundness_and_errors.html)
- [Pran IR (PIR) & Bundles](https://ch-abhinav.github.io/Pran/book/08_pir_and_bundles.html)
- [Adaptive JIT & Mathematical Laws](https://ch-abhinav.github.io/Pran/book/09_adaptive_jit_laws.html)
- [Standard Library core.* (11 modules)](https://ch-abhinav.github.io/Pran/book/10_stdlib_core.html)
- [Standard Library std.* (11 modules)](https://ch-abhinav.github.io/Pran/book/11_stdlib_std_and_modules.html)
- [Benchmarks & Roadmap](https://ch-abhinav.github.io/Pran/book/14_benchmarks_and_roadmap.html)

## Hard Rules (Do Not Hallucinate)
- No `async`/`await`, no traits, no closures/lambdas, no macros, no `pran add`, no Rust lifetimes `'a`.
- Generics use square brackets `[T]`. Escape literal `{` in normal strings as `{{`.
- Errors use `T?` (`Option[T]`), `T ! E` (`Result[T, E]`), exhaustive `match`, and postfix `?`.
"""
    llms_path = WEB_DIR / "llms.txt"
    llms_path.write_text(llms_txt.strip() + "\n", encoding="utf-8")

    chunks = [
        "# Pran v0.2.0 — Complete AI Coding Context (Auto-Generated)",
        "",
        "Generated directly from `book/src/*.md` and `stdlib/**/*.pran` by `scripts/build_docs.py`.",
        "Zero unimplemented features: no async/await, no traits, no closures, no macros, no pran add, no 'a lifetimes.",
        "",
        extract_stdlib_api_summary(),
        "",
        "---",
    ]
    for title, md_file in flat:
        chunks.append(f"\n<!-- Chapter: {title} ({md_file}) -->\n")
        chunks.append((BOOK_SRC / md_file).read_text(encoding="utf-8").strip())
        chunks.append("\n---\n")

    full_path = WEB_DIR / "llms-full.txt"
    full_path.write_text("\n".join(chunks), encoding="utf-8")
    return llms_path.stat().st_size, full_path.stat().st_size


def main() -> None:
    OUT_BOOK.mkdir(parents=True, exist_ok=True)
    sections, flat = parse_summary()
    (OUT_BOOK / "book.css").write_text(BOOK_CSS.strip() + "\n", encoding="utf-8")
    (OUT_BOOK / "book.js").write_text(BOOK_JS.strip() + "\n", encoding="utf-8")

    search_index = []
    for idx, (title, md_file) in enumerate(flat):
        md_text = (BOOK_SRC / md_file).read_text(encoding="utf-8")
        body_html, toc, plain = markdown_to_html(md_text)
        prev_item = flat[idx - 1] if idx > 0 else None
        next_item = flat[idx + 1] if idx + 1 < len(flat) else None
        page_html = render_page(title, body_html, toc, sections, md_file, prev_item, next_item)
        out_name = md_file.replace(".md", ".html")
        (OUT_BOOK / out_name).write_text(page_html, encoding="utf-8")
        if idx == 0:
            (OUT_BOOK / "index.html").write_text(page_html, encoding="utf-8")
        search_index.append({"title": title, "href": out_name, "text": plain[:4000]})

    (OUT_BOOK / "search_index.json").write_text(json.dumps(search_index, ensure_ascii=False), encoding="utf-8")
    sz_short, sz_full = generate_llms_files(flat)
    print(f"build_docs: rendered {len(flat)} chapters + index.html -> {OUT_BOOK}")
    print(f"build_docs: web/llms.txt = {sz_short} bytes, web/llms-full.txt = {sz_full} bytes")
    if sz_short >= 3072:
        raise SystemExit(f"ERROR: web/llms.txt exceeds 3 KB budget ({sz_short} bytes)")


if __name__ == "__main__":
    main()
