"""Render a list of messages into a single self-contained HTML file."""
import datetime
import html

TZ = datetime.timezone(datetime.timedelta(hours=8))
CSS = """
:root{--bg:#f7f7f8;--fg:#1f2328;--dim:#6b7280;--line:#e5e7eb;--me:#e8f2ff;--accent:#2f6fed}
@media (prefers-color-scheme: dark){:root{--bg:#111418;--fg:#e6e6e6;--dim:#9aa4b2;--line:#262b33;--me:#16233a;--accent:#6aa1ff}}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--fg);font:15px/1.6 -apple-system,"Segoe UI","Noto Sans CJK SC","PingFang SC",sans-serif}
header{position:sticky;top:0;background:var(--bg);border-bottom:1px solid var(--line);padding:14px 20px 10px;z-index:5}
h1{font-size:17px;margin:0 0 4px}
.meta{color:var(--dim);font-size:12.5px}
.tools{display:flex;gap:8px;align-items:center;margin-top:8px;flex-wrap:wrap}
input#q{flex:1;min-width:180px;padding:7px 10px;border:1px solid var(--line);border-radius:8px;background:transparent;color:inherit}
input#q:focus{outline:2px solid var(--accent);outline-offset:1px}
.daynav{display:flex;gap:6px;flex-wrap:wrap;margin-top:8px}
.daynav a{font-size:12px;color:var(--accent);text-decoration:none;border:1px solid var(--line);border-radius:999px;padding:2px 9px}
main{max-width:920px;margin:0 auto;padding:8px 20px 60px}
section.day{margin-top:22px}
section.day h2{font-size:14px;color:var(--dim);margin:0 0 8px;font-weight:600}
section.day h2 .c{font-weight:400;opacity:.75}
.msg{display:grid;grid-template-columns:64px 150px 1fr;gap:10px;padding:4px 10px;border-radius:8px}
.msg:hover{background:rgba(127,127,127,.06)}
.msg .t{color:var(--dim);font-variant-numeric:tabular-nums;font-size:12.5px;padding-top:2px}
.msg .who{color:var(--accent);font-size:13.5px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.msg.me .who{color:#b06a00}
.msg .body{white-space:pre-wrap;word-break:break-word}
.msg.me .body{background:var(--me);border-radius:8px;padding:0 6px}
.msg.hide{display:none}
.msg mark{background:#ffe08a;color:#1f2328;border-radius:2px}
.empty{color:var(--dim);padding:24px 0}
@media (max-width:640px){.msg{grid-template-columns:52px 1fr}.msg .who{grid-column:2;font-size:12.5px}.msg .body{grid-column:2;font-size:13px}}
"""

JS = r"""
(function(){
  const q = document.getElementById('q');
  const all = Array.from(document.querySelectorAll('.msg'));
  const cnt = document.getElementById('cnt');
  function esc(s){ return s; }
  function filter(){
    const needle = (q.value || '').trim().toLowerCase();
    let shown = 0;
    all.forEach(el => {
      const hit = !needle || el.dataset.text.indexOf(needle) !== -1;
      el.classList.toggle('hide', !hit);
      if (hit) shown++;
      el.querySelectorAll('mark').forEach(m => m.replaceWith(document.createTextNode(m.textContent)));
      if (hit && needle) {
        const body = el.querySelector('.body');
        const text = body.textContent;
        const idx = text.toLowerCase().indexOf(needle);
        if (idx !== -1) {
          body.textContent = text.slice(0, idx);
          const mk = document.createElement('mark'); mk.textContent = text.slice(idx, idx + needle.length);
          body.appendChild(mk);
          body.appendChild(document.createTextNode(text.slice(idx + needle.length)));
        }
      }
    });
    document.querySelectorAll('section.day').forEach(sec => {
      const visible = sec.querySelectorAll('.msg:not(.hide)').length;
      sec.classList.toggle('hide', visible === 0);
      sec.querySelector('.c').textContent = '(' + visible + '/' + sec.querySelectorAll('.msg').length + ')';
    });
    cnt.textContent = shown + ' / ' + all.length + ' 条匹配';
  }
  q.addEventListener('input', filter);
  filter();
})();
"""


def _escape(text):
    return html.escape(text or "", quote=False)


def render(messages, title, subtitle=""):
    """messages: list of dicts from rows.parse_row, sorted by ts."""
    by_day = {}
    for msg in messages:
        day = datetime.datetime.fromtimestamp(msg["ts"], TZ).strftime("%Y-%m-%d")
        by_day.setdefault(day, []).append(msg)

    days = sorted(by_day)
    nav = "".join(f'<a href="#d-{d}">{d} ({len(by_day[d])})</a>' for d in days)

    blocks = []
    for day in days:
        rows = []
        for msg in by_day[day]:
            dt = datetime.datetime.fromtimestamp(msg["ts"], TZ)
            who = "我" if msg["dir"] in (1, 2) else (msg["card"] or msg["nick"] or msg["uid"] or "?")
            cls = "msg me" if msg["dir"] in (1, 2) else "msg"
            rows.append(
                f'<div class="{cls}" data-text="{_escape(msg["text"].lower())}">'
                f'<span class="t">{dt:%H:%M:%S}</span>'
                f'<span class="who" title="{_escape(who)}">{_escape(who)}</span>'
                f'<span class="body">{_escape(msg["text"])}</span></div>'
            )
        blocks.append(
            f'<section class="day" id="d-{day}"><h2>{day} <span class="c">({len(by_day[day])})</span></h2>'
            + "".join(rows) + "</section>"
        )

    if not messages:
        blocks = ['<p class="empty">该时间段没有消息。</p>']
    subtitle = f'<div class="meta">{_escape(subtitle)}</div>' if subtitle else ""
    return f"""<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{_escape(title)}</title><style>{CSS}</style></head>
<body>
<header>
  <h1>{_escape(title)}</h1>
  {subtitle}
  <div class="tools"><input id="q" type="search" placeholder="搜索聊天内容…"><span class="meta" id="cnt"></span></div>
  <div class="daynav">{nav}</div>
</header>
<main>
{"".join(blocks)}
</main>
<script>{JS}</script>
</body></html>
"""
