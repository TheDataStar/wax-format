"""Three small websites for the WebOS checks, as folders wss converts to packs.

    make-sources.py OUT_DIR

Each page has headings (so the box cuts passages and outlines), links between
pages, a shared stylesheet, and enough text to be found by search. The rivers
site also has "escape.html", a page that tries every way out of its frame,
for the frame-safety check.
"""
import os
import sys

OUT = sys.argv[1]

CSS = "body{font:17px/1.6 Georgia,serif;max-width:46rem;margin:2rem auto;padding:0 1rem;color:#222}h1{font-size:2rem}a{color:#0645ad}\n"


def page(title, lang, body, links):
    nav = " · ".join(f'<a href="{href}">{text}</a>' for href, text in links)
    return (f'<!doctype html><html lang="{lang}"><head><meta charset="utf-8"><title>{title}</title>'
            f'<meta name="viewport" content="width=device-width, initial-scale=1">'
            f'<link rel="stylesheet" href="style.css"></head><body><nav>{nav}</nav><h1>{title}</h1>{body}</body></html>')


def site(name, lang, pages):
    d = os.path.join(OUT, name)
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, "style.css"), "w") as f:
        f.write(CSS)
    links = [(f, t) for f, t, _ in pages]
    for fname, title, body in pages:
        with open(os.path.join(d, fname), "w", encoding="utf-8") as f:
            f.write(page(title, lang, body, links))


def sections(*parts):
    return "".join(f"<h2>{h}</h2><p>{p}</p>" for h, p in parts)


site("solar", "en", [
    ("index.html", "The Solar System", sections(
        ("The Sun", "The Sun is the star at the centre of the Solar System. It holds almost all of its mass."),
        ("Planets", "Eight planets orbit the Sun: Mercury, Venus, Earth, Mars, Jupiter, Saturn, Uranus and Neptune."),
        ("Small bodies", "Dwarf planets, asteroids and comets also orbit the Sun."))),
    ("mars.html", "Mars", sections(
        ("Surface", "Mars is a cold desert planet with the tallest volcano known, Olympus Mons."),
        ("Moons", "Mars has two small moons, Phobos and Deimos."),
        ("Exploration", "Rovers have explored the surface of Mars since 1997."))),
    ("jupiter.html", "Jupiter", sections(
        ("Size", "Jupiter is the largest planet, more than eleven times as wide as Earth."),
        ("Great Red Spot", "The Great Red Spot is a storm larger than Earth that has lasted for centuries."))),
])

site("rivers", "en", [
    ("index.html", "Rivers of the World", sections(
        ("What is a river", "A river is a natural stream of fresh water flowing towards an ocean, a sea, a lake or another river."),
        ("Longest rivers", "The Nile and the Amazon are the two longest rivers on Earth."))),
    ("nile.html", "The Nile", sections(
        ("Course", "The Nile flows north through eleven countries to the Mediterranean Sea."),
        ("Floods", "For thousands of years the yearly flood of the Nile made its valley fertile."))),
    ("amazon.html", "The Amazon", sections(
        ("Basin", "The Amazon carries more water than any other river, through the largest rainforest."),
        ("Wildlife", "The Amazon basin holds a tenth of all known species."))
        + '<img src="amazon.png" alt="A green river bend"><img src="map.svg" alt="A map that tries to run a script">'),
    # the pack zone's CSP allows the pack's own script files, not inline ones
    ("escape.html", "A page that tries to get out", '<p id=out>running</p><script src="escape.js"></script>'),
])
with open(os.path.join(OUT, "rivers", "escape.js"), "w") as f:
    f.write("var r=[];function note(k,v){r.push(k+'='+v);document.getElementById('out').textContent=r.join(' ');}\n"
            "try{top.location.href='http://example.invalid/';note('top','moved')}catch(e){note('top','blocked')}\n"
            "try{var w=window.open('http://example.invalid/');note('popup',w?'opened':'blocked')}catch(e){note('popup','blocked')}\n"
            "try{note('parent-dom',parent.document?'read':'none')}catch(e){note('parent-dom','blocked')}\n"
            "try{document.cookie='x=1';note('cookie',document.cookie?'kept':'none')}catch(e){note('cookie','blocked')}\n"
            "fetch('http://home.deltos.lan/api/v1/session',{credentials:'include'}).then(function(x){note('api',x.status)},function(){note('api','blocked')});\n")

# a small real picture, and an SVG with a script that must never run on the
# WebOS's origin when reader view shows it (or someone opens it on its own)
import struct, zlib
def png(w, h, rgb):
    raw = b"".join(b"\x00" + bytes(rgb) * w for _ in range(h))
    chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
with open(os.path.join(OUT, "rivers", "amazon.png"), "wb") as f:
    f.write(png(64, 40, (46, 125, 50)))
with open(os.path.join(OUT, "rivers", "map.svg"), "w") as f:
    f.write('<svg xmlns="http://www.w3.org/2000/svg" width="64" height="40"><rect width="64" height="40" fill="#1565c0"/>'
            '<script>fetch("/api/v1/session").then(function(){document.title="ran"});document.title="ran"</script></svg>')

site("volcans", "fr", [
    ("index.html", "Les volcans", sections(
        ("Qu'est-ce qu'un volcan", "Un volcan est une ouverture de la croûte terrestre par laquelle sort le magma."),
        ("Éruptions", "Les éruptions peuvent être explosives ou effusives."))),
    ("etna.html", "L'Etna", sections(
        ("Situation", "L'Etna se trouve en Sicile ; c'est le volcan le plus actif d'Europe."),)),
])
