"""Build a public Omni catalog from a CSV, offline, using only Python 3.9+."""
import argparse
import csv
import hashlib
import io
import re
import json
import sqlite3
import tempfile
import zipfile
from contextlib import closing
from pathlib import Path

# Only open the empty template exported by the test server. Never open a user's database.
TEMPLATE_SHA = "e22d4652309375af305e61526bf50c726a33eeb552fe4210ffbaa8e7b4021572"
COLUMNS = "id,title,author,series,language,year,category,cover".split(",")


def isbn13(value, line):
    if not value:
        return ""
    code = re.sub(r"[-\s]", "", value).upper()
    if re.fullmatch(r"[0-9]{9}[0-9X]", code):
        if sum((10 - i) * (10 if c == "X" else int(c)) for i, c in enumerate(code)) % 11:
            raise ValueError(f"Line {line}: invalid ISBN-10 checksum")
        code = "978" + code[:9]
    elif not re.fullmatch(r"97[89][0-9]{10}", code):
        raise ValueError(f"Line {line}: expected ISBN-10 or ISBN-13")
    digit = str(-sum(int(c) * (1 if i % 2 == 0 else 3) for i, c in enumerate(code[:12])) % 10)
    if len(code) == 13 and code[-1] != digit:
        raise ValueError(f"Line {line}: invalid ISBN-13 checksum")
    return code[:12] + digit


def make_catalog(source, output):
    if output.suffix.lower() != ".omnicatalog":
        raise ValueError("Output must end in .omnicatalog")
    template = Path(__file__).with_name("blank.omnicatalog").read_bytes()
    if hashlib.sha256(template).hexdigest() != TEMPLATE_SHA:
        raise ValueError("Use the original blank.omnicatalog from the kit")
    with zipfile.ZipFile(io.BytesIO(template)) as archive:
        files = {key: archive.read(key) for key in json.loads(archive.read("manifest.json"))["files"]}
    languages = json.loads(files["Languages.json"])
    ids = set()
    hashes_seen = set()
    with tempfile.TemporaryDirectory() as tmp:
        dbfile = Path(tmp) / "catalog.sqlite"
        dbfile.write_bytes(files.pop("catalog.sqlite"))
        with closing(sqlite3.connect(dbfile)) as db, source.open(encoding="utf-8-sig", newline="") as f:
            rows = csv.DictReader(f)
            header = rows.fieldnames or []
            if (len(set(header)) != len(header) or not set(COLUMNS).issubset(header)
                    or set(header) - set(COLUMNS) - {"md5", "isbn"}):
                raise ValueError("Expected columns: " + ",".join(COLUMNS) + " and optional md5,isbn")
            for row in rows:
                if None in row or None in row.values():
                    raise ValueError(f"Line {rows.line_num}: column count does not match header")
                key, title, author, series, lang, year, category, cover = (row[k].strip() for k in COLUMNS)
                if not key.isdecimal() or not 0 < int(key) < 900000 or int(key) in ids:
                    raise ValueError(f"Line {rows.line_num}: use a unique id between 1 and 899999")
                if not title or lang not in languages or (year and not (year.isdecimal() and len(year) == 4)):
                    raise ValueError(f"Line {rows.line_num}: check title, language and year")
                isbn = isbn13(row.get("isbn", "").strip(), rows.line_num)
                md5 = row.get("md5", "").strip().lower()
                if md5 and (not re.fullmatch("[0-9a-f]{32}", md5) or md5 in hashes_seen):
                    raise ValueError(f"Line {rows.line_num}: invalid or duplicate MD5")
                ids.add(int(key))
                series = series or "(不分系列)"
                db.execute("INSERT OR IGNORE INTO series(名称,类型) VALUES(?, '其他')", (series,))
                db.execute("""INSERT INTO works(work_id,书名,作者,语言,年份,类别,文件数,isbn,series_id)
                              SELECT ?,?,?,?,?,?,0,?,series_id FROM series WHERE 名称=?""",
                           (int(key), title, author, lang, int(year) if year else None, category or "小说", isbn or None, series))
                if md5:
                    # Identifier only. A digest supplies neither a download format nor a size.
                    if not hashes_seen:
                        db.execute("""CREATE TABLE work_md5(work_id INTEGER PRIMARY KEY REFERENCES works,
                                      md5 TEXT NOT NULL UNIQUE)""")
                    db.execute("INSERT INTO work_md5 VALUES (?,?)", (int(key), md5))
                    hashes_seen.add(md5)
                if cover:
                    path = source.parent / cover
                    if cover not in (key + ".jpg", key + ".png", key + ".webp") or path.is_symlink():
                        raise ValueError(f"Line {rows.line_num}: expected id.jpg, id.png or id.webp")
                    if path.stat().st_size > 20 * 1024 * 1024:
                        raise ValueError(f"Cover too large: {cover}")
                    image = path.read_bytes()
                    magic = {".jpg": b"\xff\xd8", ".png": b"\x89PNG", ".webp": b"RIFF"}
                    if not image.startswith(magic[path.suffix]) or (path.suffix == ".webp" and image[8:12] != b"WEBP"):
                        raise ValueError(f"Wrong cover format: {cover}")
                    name = "covers/" + hashlib.sha256(image).hexdigest() + path.suffix
                    files[name] = image
                    db.execute("INSERT INTO metadata(work_id,封面) VALUES(?,?)", (int(key), name))
            if not ids:
                raise ValueError("Add at least one title")
            db.commit()
        files["catalog.sqlite"] = dbfile.read_bytes()
    hashes = {name: hashlib.sha256(data).hexdigest() for name, data in files.items()}
    manifest = dict(schema=1, works=len(ids), files=hashes)
    files["manifest.json"] = json.dumps(manifest, ensure_ascii=False).encode()
    if len(files["manifest.json"]) >= 8 << 20 or sum(map(len, files.values())) >= 2 << 30:
        raise ValueError("Catalog too large. Reduce the number or size of covers.")
    with zipfile.ZipFile(output, "x", compression=zipfile.ZIP_DEFLATED) as archive:
        for name, data in files.items():
            archive.writestr(name, data)
    print(f"{output} · {len(ids)} works")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csv", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        make_catalog(args.csv, args.output)
    except (OSError, ValueError, csv.Error, sqlite3.Error) as exc:
        parser.error(str(exc))
