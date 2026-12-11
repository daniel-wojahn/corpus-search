#!/usr/bin/env python3
"""Build a private local lookup index from an upstream public dictionaries directory."""
import argparse
import os
from pathlib import Path
import re
import sqlite3
import tempfile
import unicodedata


def key(text):
    return " ".join(unicodedata.normalize("NFC", text).replace("’", "'").strip(" /").split())


def entry_rows(source):
    with source.open(encoding="utf-8-sig") as file:
        for line in file:
            if line.lstrip().startswith("#"):
                continue
            headword, separator, definition = line.rstrip("\r\n").partition("|")
            normalized = key(headword)
            if separator and normalized and definition.strip():
                yield normalized, headword.strip(), definition.replace(r"\n", "\n"), source.name


def build(sources, destination, revision):
    dictionaries = sorted(path for path in sources.iterdir() if path.is_file() and re.match(r"^\d+-", path.name))
    if not dictionaries:
        raise ValueError("Choose Steinert's _input/dictionaries/public directory.")
    destination.parent.mkdir(parents=True, exist_ok=True)
    fd, temp = tempfile.mkstemp(prefix=".steinert-", suffix=".sqlite3", dir=destination.parent)
    os.close(fd)
    try:
        index = sqlite3.connect(temp)
        try:
            index.executescript("""
                CREATE TABLE entries (key TEXT NOT NULL, headword TEXT NOT NULL,
                    definition TEXT NOT NULL, source TEXT NOT NULL);
                CREATE TABLE metadata (source_count INTEGER NOT NULL, revision TEXT NOT NULL);
            """)
            for source in dictionaries:
                rows = index.executemany("INSERT INTO entries VALUES (?, ?, ?, ?)", entry_rows(source)).rowcount
                if rows == 0:
                    raise ValueError(f"No dictionary entries read from {source.name}")
            index.execute("CREATE INDEX entries_key ON entries(key, source)")
            index.execute("INSERT INTO metadata VALUES (?, ?)", (len(dictionaries), revision))
            index.commit()
            count = index.execute("SELECT COUNT(*) FROM entries").fetchone()[0]
            if index.execute("PRAGMA quick_check").fetchone()[0] != "ok":
                raise ValueError("Dictionary integrity check failed.")
        finally:
            index.close()
        os.replace(temp, destination)
        print(f"Indexed {count:,} entries from {len(dictionaries)} dictionaries.")
    finally:
        Path(temp).unlink(missing_ok=True)


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("sources", type=Path)
parser.add_argument("--output", type=Path, default=Path.home() / "Library/Application Support/Corpus Search/steinert.sqlite3")
parser.add_argument("--revision", default="local")
args = parser.parse_args()
build(args.sources, args.output, args.revision)
