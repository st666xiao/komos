"""Run the M4a contract against two isolated loopback servers."""

import argparse
import base64
import hashlib
import http.cookiejar
import io
import json
import os
import queue
import secrets
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from contextlib import ExitStack, closing
from pathlib import Path

from xml.etree import ElementTree as ET

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "fixtures"))
from gen_barcode import generate as generate_barcode
from gen_epub import generate as generate_epub
from gen_pdf import generate as generate_pdf
from gen_rar import generate as generate_rar, png as rar_png

opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
png = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108000000003a7e9b550000000a49444154789c636000000002000148afa4710000000049454e44ae426082"
)
ns = {"a": "http://www.w3.org/2005/Atom"}
PW = secrets.token_urlsafe(24)
ADMIN = "admin@example.invalid"
LIMITED = "restricted@example.invalid"
AGE_LIMITED = "age-restricted@example.invalid"
FIXTURE_ISBN = "9780306406157"


def basic(email):
    return {
        "Authorization": "Basic " + base64.b64encode(f"{email}:{PW}".encode()).decode()
    }


def request(host, path, method="GET", data=None, headers=None, *, timeout=10, raw=None):
    headers = dict(basic(ADMIN) if headers is None else headers)
    if raw is not None:
        data = raw
    elif data is not None:
        data = json.dumps(data).encode()
        headers["Content-Type"] = "application/json"
    elif method in ("POST", "PUT", "PATCH"):
        data = b""
    req = urllib.request.Request(host + path, data=data, method=method, headers=headers)
    try:
        with opener.open(req, timeout=timeout) as res:
            return res.status, res.headers, res.read()
    except urllib.error.HTTPError as err:
        return err.code, err.headers, err.read()


def result(path, method="GET", data=None):
    status, _, body = request(java_host, path, method, data)
    assert status in (200, 201, 202, 204), (method, path, status, body[:220])
    return json.loads(body) if body else None


def health(host, path, proc):
    for _ in range(150):
        assert proc.poll() is None, proc.returncode
        try:
            if request(host, path, headers={})[0] == 200:
                return
        except OSError:
            pass
        time.sleep(0.4)
    raise RuntimeError(f"startup timeout for {host}")


def start(args, env, log):
    with log.open("wb") as out:
        return subprocess.Popen(args, env=env, stdout=out, stderr=subprocess.STDOUT)


def close(proc):
    proc.terminate()
    try:
        proc.wait(timeout=15)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)


def setup(images=(png, png, png)):
    request(
        java_host,
        "/api/v1/claim",
        "POST",
        headers={"X-Komga-Email": ADMIN, "X-Komga-Password": PW},
    )
    if not result("/api/v1/libraries"):
        for shelf, series, book_names in [
            ("Shelf A", "First Series", ["Issue 1", "Issue 2"]),
            ("Shelf B", "Second Series", ["Issue 3"]),
        ]:
            directory = root / shelf / series
            directory.mkdir(parents=True, exist_ok=True)
            for issue in book_names:
                with zipfile.ZipFile(
                    directory / (issue + ".cbz"), "w", zipfile.ZIP_DEFLATED
                ) as doc:
                    for page, image in enumerate(images, 1):
                        doc.writestr(f"{page:02}.png", image)
                    isbn = f"<GTIN>{FIXTURE_ISBN}</GTIN>" if issue == "Issue 2" else ""
                    doc.writestr(
                        "ComicInfo.xml",
                        f"<ComicInfo><Title>{issue}</Title><Series>{series}</Series><Number>{issue[-1]}</Number><Writer>Fixture Author</Writer><Genre>Adventure</Genre><Tags>fixture tag</Tags><Publisher>Fixture Publisher</Publisher>{isbn}</ComicInfo>",
                    )
            time.sleep(1.2)
            result(
                "/api/v1/libraries",
                "POST",
                {
                    "name": shelf,
                    "root": str(root / shelf),
                    "scanCbx": True,
                    "scanOnStartup": False,
                },
            )
    libs = {row["name"]: row["id"] for row in result("/api/v1/libraries")}
    for lib in libs.values():
        result(f"/api/v1/libraries/{lib}/scan", "POST")
    payload = {
        "condition": {
            "allOf": [
                {"deleted": {"operator": "isFalse"}},
                {"mediaStatus": {"operator": "is", "value": "READY"}},
            ]
        }
    }
    for _ in range(120):
        content = result("/api/v1/books/list?unpaged=true", "POST", payload)["content"]
        if len(content) == 3 and all(book["metadata"]["authors"] for book in content):
            break
        time.sleep(0.5)
    assert len(content) == 3, content
    book1, book2, book3 = sorted(content, key=lambda b: b["name"])
    id1, id2, id3 = (b["id"] for b in (book1, book2, book3))
    s1, s2 = (b["seriesId"] for b in (book1, book3))
    links = result("/api/v1/readlists?unpaged=true")["content"]
    if not links:
        result(
            "/api/v1/readlists",
            "POST",
            {
                "name": "Fixture Mixed",
                "bookIds": [id1, id3],
                "ordered": True,
                "summary": "Fixture summary",
            },
        )
        result(
            "/api/v1/readlists",
            "POST",
            {"name": "Fixture Second", "bookIds": [id3], "ordered": True},
        )
    col = result("/api/v1/collections?unpaged=true")["content"]
    if not col:
        result(
            "/api/v1/collections",
            "POST",
            {"name": "Fixture Series", "seriesIds": [s2, s1], "ordered": True},
        )
    if not any(u["email"] == LIMITED for u in result("/api/v2/users")):
        result(
            "/api/v2/users",
            "POST",
            {
                "email": LIMITED,
                "password": PW,
                "roles": ["PAGE_STREAMING"],
                "sharedLibraries": {"all": False, "libraryIds": [libs["Shelf A"]]},
            },
        )
    result(
        f"/api/v1/series/{s1}/metadata",
        "PATCH",
        {"alternateTitles": [{"label": "Chinese", "title": "漫画别名"}]},
    )
    result(f"/api/v1/books/{id1}/read-progress", "PATCH", {"page": 1})
    result(f"/api/v1/books/{id2}/read-progress", "DELETE")
    result(f"/api/v1/books/{id3}/read-progress", "DELETE")
    rl = next(
        i["id"]
        for i in result("/api/v1/readlists?unpaged=true")["content"]
        if i["name"] == "Fixture Mixed"
    )
    collection = result("/api/v1/collections?unpaged=true")["content"][0]["id"]
    status, _, body = request(java_host, "/v3/api-docs", timeout=30)
    assert status == 200 and json.loads(body)["info"]["version"] == "1.30.1"
    (root / "komga-openapi.json").write_bytes(body)
    print("Upstream Komga 1.30.1 OpenAPI loaded", flush=True)
    return libs["Shelf A"], libs["Shelf B"], id1, id2, id3, s1, rl, collection


def setup_series_lists(context):
    _, _, _, _, b3, s1, _, _ = context
    s2 = result(f"/api/v1/books/{b3}")["seriesId"]

    def collection(name, ordered, members):
        return result(
            "/api/v1/collections",
            "POST",
            {
                "name": name,
                "ordered": ordered,
                "seriesIds": members,
            },
        )["id"]

    alphabetical = collection("Fixture Alphabetical", False, [s2, s1])
    private = collection("Fixture Private", True, [s2])
    result(
        f"/api/v1/series/{s1}/metadata",
        "PATCH",
        {
            "status": "ENDED",
            "language": "fr",
            "ageRating": 12,
            "totalBookCount": 2,
        },
    )
    result(f"/api/v1/series/{s2}/metadata", "PATCH", {"totalBookCount": 3})
    result(
        "/api/v2/users",
        "POST",
        {
            "email": AGE_LIMITED,
            "password": PW,
            "roles": ["PAGE_STREAMING"],
            "sharedLibraries": {"all": True, "libraryIds": []},
            "ageRestriction": {"age": 12, "restriction": "EXCLUDE"},
        },
    )
    # Only this run's disposable Java database is edited, before taking the
    # Rust import snapshot. Avoid relying on scanner timing for either order.
    with closing(sqlite3.connect(old_dir / "database.sqlite")) as db, db:
        db.executemany(
            "UPDATE SERIES SET CREATED_DATE=?, LAST_MODIFIED_DATE=?, ONESHOT=? WHERE ID=?",
            [
                ("2024-01-01 00:00:00", "2024-03-01 00:00:00", 0, s1),
                ("2024-02-01 00:00:00", "2024-02-01 00:00:00", 1, s2),
            ],
        )
        db.execute(
            "UPDATE BOOK_METADATA_AGGREGATION SET RELEASE_DATE='2020-12-31' WHERE SERIES_ID=?",
            (s1,),
        )
    return s2, alphabetical, private


def setup_book_navigation(context):
    _, _, b1, b2, b3, _, _, _ = context

    def reading_list(name, ordered):
        return result(
            "/api/v1/readlists",
            "POST",
            {"name": name, "ordered": ordered, "bookIds": [b2, b1, b3]},
        )["id"]

    ordered = reading_list("Fixture Position Order", True)
    unordered = reading_list("Fixture Release Order", False)
    with closing(sqlite3.connect(old_dir / "database.sqlite")) as db, db:
        for month, book in enumerate((b2, b3, b1), start=1):
            date = f"2024-{month:02d}-01"
            db.execute(
                "UPDATE BOOK SET LAST_MODIFIED_DATE=? WHERE ID=?",
                (date + " 00:00:00", book),
            )
            db.execute(
                "UPDATE BOOK_METADATA SET RELEASE_DATE=? WHERE BOOK_ID=?", (date, book)
            )
    return ordered, unordered


def global_book_cases(add, context):
    liba, libb, b1, b2, b3, _, _, _ = context
    path = "/api/v1/books"
    order = "sort=metadata.numberSort,asc"
    add(path, ids=sorted([b1, b2, b3]), mode="unordered-page")
    add(path + "?search=", ids=sorted([b1, b2, b3]), mode="unordered-page")
    for query, ids in [
        ("", [b1, b2, b3]),
        ("size=1&page=1", [b2]),
        ("size=1&page=3", []),
        ("size=1&page=3&unpaged=yes", [b1, b2, b3]),
        (f"library_id={libb}&library_id={liba}", [b1, b2, b3]),
        (f"library_id={libb},{liba}", [b1, b2, b3]),
        ("read_status=READ", [b1, b3]),
        ("read_status=IN_PROGRESS,UNREAD", [b2]),
        ("media_status=READY,ERROR&tag=F%C3%8DXTURE+TAG", [b1, b2, b3]),
        ("media_status=ERROR", []),
        ("released_after=2024-02-01", [b1]),
        ("released_after=2024-02-01%2B10:00", [b1]),
        ("released_after=2024-01-01", [b1, b3]),
        ("released_after=2024-03-01", []),
        ("released_after=", [b1, b2, b3]),
        ("released_after=2024-02-01&read_status=UNREAD", []),
        ("author=unrelated,writer&deleted=true", [b1, b2, b3]),
        ("search=Issue", [b1, b2, b3]),
    ]:
        add(path + "?" + "&".join(value for value in (order, query) if value), ids=ids)
    add(path + "?sort=media.pagesCount,desc&sort=name,desc", ids=[b3, b2, b1])
    add(path + "?search=Issue+2", ids=[b2])
    add(path + f"?search={FIXTURE_ISBN}&sort=relevance", ids=[b2])
    add(path + "?search=nonexistentterm", ids=[])
    add(path + "?" + order + "&read_status=UNREAD", auth=basic(LIMITED), ids=[b1, b2])
    add(path + "?" + order + f"&library_id={libb}", auth=basic(LIMITED), ids=[])
    add(path + "?" + order, auth=basic(AGE_LIMITED), ids=[b3])
    add(path, auth={}, mode="error", expected_status=401)
    for query in [
        "released_after=2023-02-29",
        "released_after=2024-02-01T00:00:00Z",
        "released_after=bad",
        "media_status=ready",
        "read_status=wrong",
        "unpaged=wrong",
    ]:
        add(path + "?" + query, mode="error", expected_status=400)
    add(path + "?read_status=READ,", mode="error", expected_status=500)


def book_navigation_cases(add, context, fixture):
    _, libb, b1, b2, b3, series_id, mixed, _ = context
    ordered, unordered = fixture
    limited, age_limited = basic(LIMITED), basic(AGE_LIMITED)
    latest = "/api/v1/books/latest"
    add(latest, ids=[b1, b3, b2])
    add(latest + "?size=1&page=1", ids=[b3])
    add(latest + "?size=1&page=3", ids=[])
    add(latest + "?unpaged=true&size=1&page=1", ids=[b1, b3, b2])
    add(latest + f"?sort=lastModifiedDate,asc&library_id={libb}", ids=[b1, b3, b2])
    add(latest, auth=limited, ids=[b1, b2])
    add(latest, auth=age_limited, ids=[b3])
    add(latest, mode="error", auth={}, expected_status=401)
    add(latest + "?unpaged=abc", mode="error", expected_status=400)
    add(latest + "?unpaged=yes", ids=[b1, b3, b2])
    add(latest + "?page=-1&size=0", ids=[b1, b3, b2])

    books = "/api/v1/books/"
    # These existing routes share the BookDto used by the new endpoints.
    add(books + b1, auth=limited, ids=[b1])
    add(f"/api/v1/series/{series_id}/books?unpaged=true", auth=limited, ids=[b1, b2])
    add(f"/api/v1/readlists/{mixed}/books?unpaged=true", auth=limited, ids=[b1])
    add(books + f"{b1}/next", ids=[b2])
    add(books + f"{b2}/previous", ids=[b1])
    add(books + f"{b1}/next", auth=limited, ids=[b2])
    add(books + f"{b1}/previous", mode="error", expected_status=404)
    add(books + f"{b2}/next", mode="error", expected_status=404)
    add(books + f"{b3}/next", mode="error", auth=limited, expected_status=403)
    add(books + f"{b1}/next", mode="error", auth=age_limited, expected_status=403)
    add(books + "no-such-book/next", mode="error", expected_status=500)
    add(books + "no-such-book/next", mode="error", auth=limited, expected_status=404)

    readlists = "/api/v1/readlists/"
    ordered_books = readlists + f"{mixed}/books/"
    add(ordered_books + f"{b1}/next", ids=[b3])
    add(ordered_books + f"{b3}/previous", ids=[b1])
    add(ordered_books + f"{b3}/next", mode="error", expected_status=404)
    add(ordered_books + f"{b1}/next", mode="error", auth=limited, expected_status=404)
    add(
        ordered_books + f"{b3}/previous",
        mode="error",
        auth=age_limited,
        expected_status=404,
    )
    add(ordered_books + f"{b2}/next", mode="error", expected_status=404)
    add(readlists + f"no-such-list/books/{b1}/next", mode="error", expected_status=404)
    add(readlists + f"{ordered}/books/{b2}/next", ids=[b1])
    add(readlists + f"{ordered}/books/{b1}/previous", auth=limited, ids=[b2])

    unordered_books = readlists + f"{unordered}/books/"
    add(unordered_books + f"{b2}/next", ids=[b3])
    add(unordered_books + f"{b3}/next", ids=[b1])
    add(unordered_books + f"{b1}/previous", ids=[b3])
    add(unordered_books + f"{b2}/next", auth=limited, ids=[b1])
    add(unordered_books + f"{b1}/previous", auth=limited, ids=[b2])
    add(
        unordered_books + f"{b3}/previous",
        mode="error",
        auth=limited,
        expected_status=404,
    )
    add(
        unordered_books + f"{b2}/next",
        mode="error",
        auth=age_limited,
        expected_status=404,
    )


def book_navigation_edge_cases(add, context, fixture):
    _, _, b1, b2, b3, _, _, _ = context
    _, unordered = fixture
    for database in (old_dir / "database.sqlite", root / "new.sqlite"):
        with closing(sqlite3.connect(database)) as db, db:
            # Two books with the same volume number should not be siblings.
            db.execute("UPDATE book_metadata SET number_sort=1 WHERE book_id=?", (b2,))
            # A missing release date sorts before either book with the same date.
            db.execute(
                "UPDATE book_metadata SET release_date=NULL WHERE book_id=?", (b3,)
            )
            db.execute(
                "UPDATE book_metadata SET release_date='2024-01-01' WHERE book_id IN (?,?)",
                (b1, b2),
            )
    add(f"/api/v1/books/{b1}/next", mode="error", expected_status=404)
    add(f"/api/v1/books/{b2}/previous", mode="error", expected_status=404)
    first, second = sorted((b1, b2))
    path = f"/api/v1/readlists/{unordered}/books/"
    add(path + f"{b3}/next", ids=[first])
    add(path + f"{first}/next", ids=[second])
    add(path + f"{second}/previous", ids=[first])


def set_reference_deleted(context, deleted):
    _, _, _, _, book_id, series_id, _, _ = context
    date = "2024-04-01 00:00:00" if deleted else None
    for database, column in [
        (old_dir / "database.sqlite", "deleted_date"),
        (root / "new.sqlite", "deleted_at"),
    ]:
        with closing(sqlite3.connect(database)) as db, db:
            db.execute(f"UPDATE series SET {column}=? WHERE id=?", (date, series_id))
            db.execute(f"UPDATE book SET {column}=? WHERE id=?", (date, book_id))


def reference_cases(add, context, series_fixture, navigation_fixture):
    _, _, b1, b2, b3, s1, mixed, collection = context
    s2, alphabetical, private = series_fixture
    ordered, unordered = navigation_fixture
    limited, age_limited = basic(LIMITED), basic(AGE_LIMITED)
    for kind, parent, accessible, blocked, references in (
        ("series", "collections", s1, s2, [collection, alphabetical]),
        ("books", "readlists", b1, b3, [mixed, ordered, unordered]),
    ):
        path = f"/api/v1/{kind}/{{}}/{parent}"
        add(path.format(accessible), ids=sorted(references))
        add(path.format(accessible), auth=limited, ids=sorted(references))
        add(
            path.format(accessible), auth=age_limited, mode="error", expected_status=403
        )
        add(path.format(blocked), auth=limited, mode="error", expected_status=403)
        add(path.format(blocked), auth={}, mode="error", expected_status=401)
        missing = path.format("no-such-item")
        add(missing, ids=[])
        add(missing, auth=limited, mode="error", expected_status=404)
        add(
            missing,
            auth=age_limited,
            mode="error",
            expected_status=500 if kind == "series" else 404,
        )
    add(f"/api/v1/books/{b2}/readlists", ids=sorted([ordered, unordered]))
    add(f"/api/v1/books/{b3}/readlists", auth=age_limited)
    add(
        f"/api/v1/series/{s2}/collections",
        auth=age_limited,
        ids=sorted([collection, alphabetical, private]),
    )


def w1_cases(add, context, series_fixture):
    liba, libb, b1, b2, _, s1, readlist, coll = context
    s2, _, private = series_fixture
    shared = basic(LIMITED)
    dictionaries = {
        "v2/authors": ("series_id", "readlist_id", "search=jane&role=writer"),
        "v2/authors/names": ("series_id", "readlist_id", "search=HELP"),
        "v2/authors/roles": ("series_id", "readlist_id"),
        "v2/genres": ("search=advent",),
        "v2/languages": ("search=FR",),
        "v2/publishers": ("search=Fixture",),
        "v2/age-ratings": (),
        "v2/sharing-labels": ("search=fixture",),
        "v2/tags": ("series_id", "readlist_id", "search=fabula", "include=SERIES", "include=BOOK"),
        "v2/series/release-years": (),
        "v3/notable-entities": ("series_id", "readlist_id", "search=elan&kind=character"),
        "v3/notable-entities/kinds": ("series_id", "readlist_id"),
        "v3/notable-entities/names": ("series_id", "readlist_id", "search=ELAN"),
    }
    for route, extra in dictionaries.items():
        path = "/api/" + route
        add(path)
        add(path, auth=shared)
        add(path, auth=basic(AGE_LIMITED))
        add(path, auth={}, mode="error", expected_status=401)
        add(path + "?size=1&page=1")
        add(path + "?unpaged=true&sort=ignored,desc")
        add(path + "?unpaged=invalid", mode="error", expected_status=400)
        add(path + f"?library_id={liba},{libb}&collection_id=missing")
        add(path + f"?library_id={libb}", auth=shared)
        add(path + f"?collection_id={private}", auth=shared)
        add(path + f"?collection_id={coll}")
        add(path + "?collection_id=missing")
        for query in extra:
            if query == "series_id":
                add(path + f"?series_id={s1}")
                add(path + f"?series_id={s2}", auth=shared)
                add(path + "?series_id=missing")
            elif query == "readlist_id":
                add(path + f"?readlist_id={readlist}", auth=shared)
            else:
                add(path + "?" + query)
    add("/api/v2/tags?include=invalid", mode="error", expected_status=400)

    for route in ("authors/names", "authors/roles", "tags/series"):
        path = "/api/v1/" + route
        add(path)
        add(path, auth=shared)
        add(path, auth={}, mode="error", expected_status=401)
    add("/api/v1/authors/names?search=helper", auth=shared)
    add(f"/api/v1/tags/series?library_id={libb}&collection_id={coll}", auth=shared)
    add(f"/api/v1/tags/series?collection_id={coll}")
    add("/api/v1/tags/series?collection_id=missing")

    for path in ("/api/v1/series", "/api/v1/series/alphabetical-groups"):
        add(path, auth={}, mode="error", expected_status=401)
        for query in ("status=invalid", "read_status=invalid", "deleted=invalid"):
            add(path + "?" + query, mode="error", expected_status=400)
        add(path + "?search_regex=%5B,TITLE", mode="error", expected_status=500)
        for query in (
            "", f"library_id={liba},{libb}", f"collection_id={coll}",
            f"collection_id={private}", "collection_id=missing", "search=First+Series",
            "search_regex=%5EFirst,TITLE", "status=ENDED&read_status=IN_PROGRESS",
            "publisher=Fixture+Publisher&language=fr&genre=Adventure",
            "tag=fixture+tag&sharing_label=fixture&age_rating=12&release_year=2020",
            "author=Fixture+Author,writer&complete=true&oneshot=false&deleted=false",
        ):
            suffix = "&" + query if query else ""
            add(path + "?sort=metadata.titleSort,asc&size=1" + suffix)
            add(path + "?sort=metadata.titleSort,asc&unpaged=true" + suffix, auth=shared)
    add("/api/v1/series?sort=name,desc&sort=metadata.titleSort,asc")
    add("/api/v1/series?sort=unknown&size=1")
    add("/api/v1/series?unpaged=invalid", mode="error", expected_status=400)

    for route in ("books/duplicates", "history", "releases", "announcements"):
        path = "/api/v1/" + route
        add(path, auth=shared, mode="error", expected_status=403)
        add(path, auth={}, mode="error", expected_status=401)
    add("/api/v1/books/duplicates?sort=name,asc", ids=[b1, b2])
    add("/api/v1/books/duplicates?sort=name,desc&size=1&page=1")
    add("/api/v1/books/duplicates?unpaged=true", mode="unordered-page", ids=sorted([b1, b2]))
    add("/api/v1/books/duplicates?unpaged=invalid", mode="error", expected_status=400)
    add("/api/v1/history", ids=["w1-delete", "w1-import"])
    add("/api/v1/history?sort=type,asc&size=1&page=1")
    add("/api/v1/releases", mode="error", expected_status=500)
    add("/api/v1/announcements", mode="error", expected_status=500)
    add("/api/v1/oauth2/providers", auth={})
    add("/api/logout", auth={}, expected_status=204)
    add("/actuator/info", mode="info")
    add("/actuator/info", auth=shared, mode="error", expected_status=403)
    add("/actuator/info", auth={}, mode="error", expected_status=401)


def w2_user(payload, *, generated=False):
    user = dict(payload)
    assert user["id"]
    if generated:
        user["id"] = "<generated>"
    for field in ("roles", "sharedLibrariesIds", "labelsAllow", "labelsExclude"):
        user[field] = sorted(user[field])
    return user


def w2_key(payload, *, created=False):
    key = dict(payload)
    assert key["id"] and key["userId"]
    key["id"] = key["userId"] = "<generated>"
    if not created:
        assert key["key"] == "******", "listed keys must be redacted"
    if created:
        value = key["key"]
        assert (
            len(value) == 32
            and all(c in "0123456789abcdef" for c in value)
            and value[12] == "4"
            and value[16] in "89ab"
        ), "expected compact UUID v4"
        key["key"] = "<generated>"
    for field in ("createdDate", "lastModifiedDate"):
        value = key[field]
        assert value.endswith("Z") and "T" in value
        key[field] = "<timestamp>"
    return key


def w2_event(payload):
    event = dict(payload)
    value = event["dateTime"]
    assert len(value) == 20 and value.endswith("Z")
    event["dateTime"] = "<timestamp>"
    event["userId"] = "<generated>" if event["userId"] else None
    event["apiKeyId"] = "<generated>" if event["apiKeyId"] else None
    return event


W2_LOCAL_STATUS = {
    "old session after account update": 401,
    "old session after admin password reset": 401,
    "self password by ID expires cookie": 401,
    "self password via me expires cookie": 401,
    "client settings keep M5 preference": 200,
}


def mutation_report(old, new, stage="W2", local_status=W2_LOCAL_STATUS):
    report = []
    for name, (old_status, payload) in old.items():
        status, actual = new.get(name, (None, None))
        expected = local_status.get(name, old_status)
        findings = (
            [f"status expected {expected}, got {status}"]
            if expected != status
            else diff(payload, actual)
        )
        report.append({
            "name": name, "kind": f"{stage} local" if name in local_status else stage,
            "viewer": "varies", "statuses": [old_status, status], "delta": findings,
        })
        print("DIFF" if findings else "PASS", stage, name, old_status, status,
              "; ".join(findings[:8]), flush=True)
    return report


def w2_call(host, evidence, official):
    def call(name, path, expected, *, method="GET", data=None, auth=None, project=None):
        status, headers, body = request(host, path, method, data, auth)
        if official and name not in W2_LOCAL_STATUS:
            assert status == expected, (name, path, status, expected)
        payload = json.loads(body) if status == expected and project else None
        evidence[name] = (status, project(payload) if payload is not None else None)
        return (headers, payload) if status == expected else ({}, None)
    return call



def w3_cases(host, context, series_fixture, official):
    evidence = {}
    _, _, b1, b2, b3, s1, _, _ = context
    s2 = series_fixture[0]
    reader = basic(LIMITED)

    def call(name, path, expected=None, *, method="GET", data=None, auth=None,
             project=None, upload=None):
        if upload is not None:
            filename, content, fields = upload
            boundary = "komga-w3-fixture"
            raw = b"".join(
                f'--{boundary}\r\nContent-Disposition: form-data; name="{key}"\r\n\r\n{value}\r\n'.encode()
                for key, value in fields.items()
            ) + (f'--{boundary}\r\nContent-Disposition: form-data; name="file"; '
                 f'filename="{filename}"\r\nContent-Type: application/octet-stream\r\n\r\n').encode()
            raw += content + f"\r\n--{boundary}--\r\n".encode()
            auth = dict(basic(ADMIN) if auth is None else auth)
            auth["Content-Type"] = f"multipart/form-data; boundary={boundary}"
        else:
            raw = None
        status, headers, body = request(host, path, method, data, auth, raw=raw)
        if expected is not None and official:
            assert status == expected, (name, status, expected, body[:220])
        result = project(headers, body) if project and status == (expected or 200) else None
        evidence[name] = (status, result)
        return body if status < 300 else b""

    def group(_, body):
        item = json.loads(body)
        item.pop("id")
        for key in ("createdDate", "lastModifiedDate"):
            time.strptime(item[key], "%Y-%m-%dT%H:%M:%SZ")
            item.pop(key)
        return item

    def thumbnail(owner):
        def project(_, body):
            def dto(item):
                item.pop("id")
                key = "collectionId" if "collectionId" in item else "readListId"
                assert item.pop(key) == owner
                return item
            payload = json.loads(body)
            return sorted(map(dto, payload), key=lambda item: item["selected"]) if isinstance(payload, list) else dto(payload)
        return project

    def contents(headers, body):
        assert headers["Content-Type"] == "application/zip"
        assert "filename*=UTF-8''" in headers["Content-Disposition"]
        with zipfile.ZipFile(io.BytesIO(body)) as archive:
            assert archive.testzip() is None
            if not official:
                assert all(entry.compress_type == zipfile.ZIP_STORED for entry in archive.infolist())
            return archive.namelist()

    for kind, field, members, visible in (
        ("collections", "seriesIds", [s2, s1], s1),
        ("readlists", "bookIds", [b3, b2, b1], b1),
    ):
        path = f"/api/v1/{kind}"
        name = f"W3 {kind}"
        creation = {"name": name, "ordered": True, field: members}
        call(f"{kind} forbidden create", path, 403, method="POST", data=creation, auth=reader)
        for label, changes in (("blank name", {"name": " \t"}),
                               ("duplicate member", {field: [visible, visible]}),
                               ("empty members", {field: []})):
            call(f"{kind} create {label}", path, 400, method="POST", data=creation | changes)
        created = call(f"{kind} create", path, 200, method="POST", data=creation, project=group)
        call(f"{kind} duplicate name", path, 400, method="POST", data=creation | {"name": name.upper()})
        other = call(f"{kind} create second", path, 200, method="POST",
                     data=creation | {"name": f"{name} second", field: [members[0]]}, project=group)
        owner = json.loads(created)["id"] if created else "unimplemented"
        other_id = json.loads(other)["id"] if other else "unimplemented-other"
        item, other_item = f"{path}/{owner}", f"{path}/{other_id}"
        call(f"{kind} restricted details", item, 200, auth=reader, project=group)
        call(f"{kind} rename conflict", item, 400, method="PATCH", data={"name": f"{name.upper()} SECOND"})
        call(f"{kind} forbidden patch", item, 403, method="PATCH", data={}, auth=reader)
        for label, changes in (("blank name", {"name": " "}),
                               ("duplicate member", {field: [visible, visible]}),
                               ("empty members", {field: []})):
            call(f"{kind} patch {label}", item, 400, method="PATCH", data=changes)
        call(f"{kind} switch unordered", item, 204, method="PATCH",
             data={"ordered": False, "name": name.upper(), "summary": "W3 summary"})
        call(f"{kind} unordered details", item, 200, project=group)
        call(f"{kind} switch ordered with new positions", item, 204, method="PATCH",
             data={"ordered": True, field: members[::-1]})
        call(f"{kind} reordered details", item, 200, project=group)
        child = "series" if kind == "collections" else "books"
        call(f"{kind} reordered member results", f"{item}/{child}?unpaged=true", 200,
             project=lambda _, body: [entry["id"] for entry in json.loads(body)["content"]])
        if kind == "readlists":
            call("readlist denied without download role", item + "/file", 403, auth=reader)
            call("readlist ZIP contents", item + "/file", 200, project=contents)
        thumbs = item + "/thumbnails"
        call(f"{kind} thumbnail before upload", item + "/thumbnail", 200)
        call(f"{kind} list starts empty", thumbs, 200, project=thumbnail(owner))
        call(f"{kind} inaccessible thumbnail list", other_item + "/thumbnails", 404, auth=reader)
        call(f"{kind} forbidden thumbnail upload", thumbs, 403, method="POST",
             upload=("image.png", png, {}), auth=reader)
        call(f"{kind} rejects non-multipart upload", thumbs, 415, method="POST", data={})
        call(f"{kind} unsupported thumbnail", thumbs, 415, method="POST", upload=("text.txt", b"text", {}))
        call(f"{kind} rejects poster over 1 MiB", thumbs, 413, method="POST",
             upload=("oversized.png", png.ljust(1024 * 1024 + 1, b"\0"), {}))
        first = call(f"{kind} upload first thumbnail", thumbs, 200, method="POST",
                     upload=("first.png", png, {}), project=thumbnail(owner))
        second = call(f"{kind} upload unselected thumbnail", thumbs, 200, method="POST",
                      upload=("second.png", png + b"second", {"selected": "false"}), project=thumbnail(owner))
        first_id = json.loads(first)["id"] if first else "unimplemented-first"
        second_id = json.loads(second)["id"] if second else "unimplemented-second"
        first_path, second_path = f"{thumbs}/{first_id}", f"{thumbs}/{second_id}"
        image = lambda _, body: body.hex()
        call(f"{kind} first poster selected", item + "/thumbnail", 200, project=image, auth=reader)
        call(f"{kind} second poster by ID", second_path, 200, project=image)
        wrong_owner = f"{other_item}/thumbnails/{first_id}"
        call(f"{kind} wrong poster owner", wrong_owner, 400)
        call(f"{kind} wrong poster owner select", wrong_owner + "/selected", 400, method="PUT")
        call(f"{kind} wrong poster owner delete", wrong_owner, 400, method="DELETE")
        call(f"{kind} forbidden poster select", second_path + "/selected", 403, method="PUT", auth=reader)
        call(f"{kind} forbidden poster delete", second_path, 403, method="DELETE", auth=reader)
        call(f"{kind} select nonexistent poster", thumbs + "/missing/selected", 404, method="PUT")
        call(f"{kind} select second poster", second_path + "/selected", 202, method="PUT")
        call(f"{kind} second poster selected", item + "/thumbnail", 200, project=image)
        call(f"{kind} list poster metadata", thumbs, 200, project=thumbnail(owner), auth=reader)
        call(f"{kind} delete second poster", second_path, 202, method="DELETE")
        call(f"{kind} delete missing poster", second_path, 404, method="DELETE")
        call(f"{kind} first poster reselected", item + "/thumbnail", 200, project=image)
        call(f"{kind} deletion forbidden", item, 403, method="DELETE", auth=reader)
        call(f"{kind} delete owner", item, 204, method="DELETE")
        call(f"{kind} GET deleted owner", item, 404)
        call(f"{kind} PATCH missing owner", item, 404, method="PATCH", data={})
        call(f"{kind} DELETE missing owner", item, 404, method="DELETE")
        call(f"{kind} delete second owner", other_item, 204, method="DELETE")

    match = "/api/v1/readlists/match/comicrack"
    cbl = (b'<ReadingList><Name>Fixture Mixed</Name><Books>'
           b'<Book Series="first series" Volume="2" Number=" 001 "/>'
           b'<Book Series="Unknown &amp; Co" Number="5"/>'
           b'</Books></ReadingList>')
    call("ComicRack rejects non-multipart upload", match, 415, method="POST", data={})
    call("ComicRack rejects a file over 1 MiB", match, 413, method="POST",
         upload=("oversized.cbl", cbl.ljust(1024 * 1024 + 1), {}))
    call("ComicRack forbidden to reader", match, 403, method="POST", auth=reader,
         upload=("list.cbl", cbl, {}))
    call("ComicRack matches issue and detects existing list", match, 200, method="POST",
         upload=("list.cbl", cbl, {}), project=lambda _, body: json.loads(body))
    for label, xml in (("invalid XML", b"<ReadingList>"),
                       ("empty books", b"<ReadingList><Name>empty</Name></ReadingList>"),
                       ("missing number", b'<ReadingList><Name>empty</Name><Books><Book Series="Demo"/></Books></ReadingList>')):
        call(f"ComicRack {label}", match, 400, method="POST", upload=("invalid.cbl", xml, {}))
    return evidence

def w2_claim(host, official):
    evidence = {}
    call = w2_call(host, evidence, official)
    path = "/api/v1/claim"
    auth = {"X-Komga-Email": ADMIN, "X-Komga-Password": PW}
    call("empty claim status", path, 200, auth={}, project=dict)
    call("missing claim header", path, 400, method="POST", auth={})
    call("claim empty database", path, 200, method="POST", auth=auth,
         project=lambda user: w2_user(user, generated=True))
    call("claimed status", path, 200, auth={}, project=dict)
    call("repeat claim", path, 400, method="POST", auth=auth)
    return evidence


def w6a_cases(host, official, root, fixture, page):
    evidence = {}
    shelf = root / "shelf"
    series_dir = shelf / "Series"
    series_dir.mkdir(parents=True)
    archive = series_dir / "original.cbz"
    archive.write_bytes(fixture)
    incoming = root / "incoming"
    incoming.mkdir()
    source = incoming / "preview.cbz"
    source.write_bytes(fixture)

    def call(name, path, *, method="GET", data=None, auth=None, project=None):
        status, headers, body = request(host, path, method, data, auth)
        payload = project(headers, body) if project and status == 200 else None
        evidence[name] = (status, payload)
        return status, body

    def wait_for(check):
        for _ in range(80):
            if check():
                return True
            time.sleep(0.25)
        return False

    status, _, body = request(host, "/api/v1/libraries", "POST", {
        "name": "W6a " + root.name, "root": str(shelf),
    })
    assert status == 200, (status, body[:220])
    library_dto = json.loads(body)
    library = library_dto["id"]
    evidence["compatible library DTO omits write switch"] = (200, "allowFileWrites" not in library_dto)
    if not official:
        status, _, raw_library = request(host, f"/api/rr/v1/libraries/{library}")
        assert status == 200 and json.loads(raw_library)["allowFileWrites"] is False
        status, _, raw_library = request(host, f"/api/rr/v1/libraries/{library}/file-writes",
                                         "PATCH", {"allowFileWrites": True})
        assert status == 204, (status, raw_library[:220])

    def books():
        status, _, body = request(host, "/api/v1/books/list?unpaged=true", "POST", {
            "condition": {"libraryId": {"operator": "is", "value": library}},
        })
        assert status == 200, body
        return json.loads(body)["content"]

    assert wait_for(books), "W6a fixture was not scanned"
    book = books()[0]
    zip_path = f"/api/v1/series/{book['seriesId']}/file"

    def zip_result(headers, body):
        with zipfile.ZipFile(io.BytesIO(body)) as archive_zip:
            entries = [(name, archive_zip.read(name) == fixture) for name in archive_zip.namelist()]
        return headers["Content-Type"], entries, "Series.zip" in headers["Content-Disposition"]

    call("series ZIP", zip_path, project=zip_result)
    call("series ZIP requires download role", zip_path, auth=basic(LIMITED))
    preview = "/api/v1/transient-books"

    def transient_fields(row):
        return {
            key: row[key] for key in ("name", "sizeBytes", "size", "status", "mediaType", "files", "comment", "number")
        } | {"pages": [{key: p[key] for key in ("number", "fileName", "mediaType", "width", "height", "sizeBytes", "size")}
                       for p in row["pages"]]}

    call("scan transient requires admin", preview, method="POST", data={"path": str(incoming)},
         auth=basic(LIMITED))
    call("scan transient inside library", preview, method="POST", data={"path": str(series_dir)})
    status, body = call("scan transient", preview, method="POST", data={"path": str(incoming)},
                        project=lambda _, data: [transient_fields(row) for row in json.loads(data)])
    transient_id = json.loads(body)[0]["id"] if status == 200 else "missing"
    item = f"{preview}/{transient_id}"
    call("transient page before analyze", f"{item}/pages/1")
    call("analyze transient", f"{item}/analyze", method="POST",
         project=lambda _, data: transient_fields(json.loads(data)))
    call("transient page", f"{item}/pages/1",
         project=lambda headers, data: (headers["Content-Type"], data == page))
    status, headers, _ = request(host, f"{item}/pages/1")
    if status == 200:
        status, _, body = request(host, f"{item}/pages/1",
                                  headers=basic(ADMIN) | {"If-Modified-Since": headers["Last-Modified"]})
        evidence["transient page conditional request"] = (status, not body)
    call("transient page out of bounds", f"{item}/pages/999")
    call("transient missing", f"{preview}/missing/analyze", method="POST")
    import_path = "/api/v1/books/import"
    def batch(mode, name):
        return {"copyMode": mode, "books": [{
            "sourceFile": str(source), "seriesId": book["seriesId"], "destinationName": name,
        }]}
    call("import requires admin", import_path, method="POST", data=batch("COPY", "forbidden"),
         auth=basic(LIMITED))
    for mode, name in (("COPY", "copied"), ("MOVE", "moved")):
        call(f"import {mode}", import_path, method="POST", data=batch(mode, name))
        destination = series_dir / f"{name}.cbz"
        if evidence[f"import {mode}"][0] == 202:
            wait_for(lambda: destination.exists() and (mode == "COPY" or not source.exists()))
        evidence[f"import {mode} filesystem"] = (200, (
            destination.exists() and destination.read_bytes() == fixture, source.exists(),
        ))
        if mode == "COPY":
            call("import destination conflict", import_path, method="POST", data=batch(mode, name))
    delete = f"/api/v1/books/{book['id']}/file"
    call("delete requires admin", delete, method="DELETE", auth=basic(LIMITED))
    archive.chmod(0o444)
    try:
        call("delete unwritable book", delete, method="DELETE")
        if official:
            assert wait_for(lambda: "Cannot delete book file, path is not writable" in
                            (root.parent / "java.log").read_text(errors="replace"))
        evidence["unwritable book remains"] = (200, archive.exists())
    finally:
        if archive.exists():
            archive.chmod(0o644)
    call("delete book", delete, method="DELETE")
    if evidence["delete book"][0] == 202:
        wait_for(lambda: not archive.exists())
    evidence["delete book filesystem"] = (200, archive.exists())
    call("delete series", zip_path, method="DELETE")
    if evidence["delete series"][0] == 202:
        wait_for(lambda: not series_dir.exists())
    evidence["delete series filesystem"] = (200, series_dir.exists())
    return evidence


class W8Stream:
    def __init__(self, host, auth):
        self.host, self.auth = host, auth
        self.ready = queue.Queue()
        self.events = queue.Queue()
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self.read, daemon=True)
        self.thread.start()

    def read(self):
        req = urllib.request.Request(self.host + "/sse/v1/events", headers=self.auth)
        try:
            with opener.open(req, timeout=22) as response:
                self.ready.put((response.status, response.headers.get_content_type()))
                name, data = None, []
                while not self.stop.is_set():
                    line = response.readline()
                    if not line:
                        break
                    line = line.decode().rstrip("\r\n")
                    if not line:
                        if name and data:
                            self.events.put((name, json.loads("\n".join(data))))
                        name, data = None, []
                    elif line.startswith("event:"):
                        name = line[6:].lstrip()
                    elif line.startswith("data:"):
                        data.append(line[5:].lstrip())
        except urllib.error.HTTPError as error:
            with error:
                self.ready.put((error.code, None))
        except (OSError, ValueError) as error:
            self.ready.put((0, type(error).__name__))

    def drain(self):
        result = []
        while True:
            try:
                result.append(self.events.get_nowait())
            except queue.Empty:
                return result


def remember_cookie(host, auth):
    status, headers, _ = request(host, "/api/v2/users/me?remember-me=true", headers=auth)
    assert status == 200
    return next((value.split(";", 1)[0] for value in headers.get_all("Set-Cookie", [])
                 if value.startswith("komga-remember-me=")), None)


def w9_migration(host, cookie):
    status, headers, body = request(host, "/api/v2/users/me", headers={"Cookie": cookie})
    return {"official cookie after migration": (status, (
        json.loads(body)["email"],
        any(value.startswith("KOMGA-SESSION=") for value in headers.get_all("Set-Cookie", [])),
    ) if status == 200 else None)}


def w9_cases(host, official, context, series_fixture, navigation_fixture):
    lib_a, lib_b, b1, b2, b3, s1, mixed_list, mixed_collection = context
    s2, _, empty_collection = series_fixture
    ordered_list, _ = navigation_fixture
    evidence = {}

    def call(name, path, *, method="GET", data=None, auth=None, project=None):
        status, headers, body = request(host, path, method, data, auth)
        payload = project(body) if project is not None and status == 200 else None
        evidence[name] = (status, payload)
        return status, headers, body

    def ids(body):
        page = json.loads(body)
        return (sorted(item["id"] for item in page["content"]), page["totalElements"])

    def members(key):
        return lambda body: (json.loads(body)[key], json.loads(body)["filtered"])

    for series, patch in [
        (s1, {"ageRating": 12, "sharingLabels": ["w9-allow"], "language": "fr"}),
        (s2, {"ageRating": None, "sharingLabels": ["w9-block"], "language": "ja"}),
    ]:
        assert request(host, f"/api/v1/series/{series}/metadata", "PATCH", patch)[0] == 204
    for book, patch in [
        (b1, {"title": "W9fixture Issue 1", "numberSort": 1,
              "releaseDate": "2010-04-10", "tags": ["w9-visible"]}),
        (b2, {"title": "W9fixture Issue 2", "numberSort": 2}),
        (b3, {"title": "W9fixture Issue 3", "numberSort": 3,
              "releaseDate": "2020-06-12", "tags": ["w9-private"]}),
    ]:
        assert request(host, f"/api/v1/books/{book}/metadata", "PATCH", patch)[0] == 204

    policies = {
        "age-allow": {"ageRestriction": {"age": 12, "restriction": "ALLOW_ONLY"}},
        "age-exclude": {"ageRestriction": {"age": 12, "restriction": "EXCLUDE"}},
        "label-allow": {"labelsAllow": [" W9-ALLOW "]},
        "label-exclude": {"labelsExclude": ["w9-block"]},
        "combined": {"ageRestriction": {"age": 11, "restriction": "ALLOW_ONLY"},
                     "labelsAllow": ["w9-allow", "w9-block"], "labelsExclude": ["w9-block"]},
    }
    for name, policy in policies.items():
        email = f"w9-{name}@example.invalid"
        status, _, body = request(host, "/api/v2/users", "POST", {
            "email": email, "password": PW, "roles": ["PAGE_STREAMING", "FILE_DOWNLOAD"],
            "sharedLibraries": {"all": False, "libraryIds": [lib_a, lib_b]}, **policy,
        })
        assert status in (200, 201), ("W9 account fixture", name, status)
        auth = basic(email)
        visible = sorted([b3, "fixture-deck-a", "fixture-deck-b"] if name == "age-exclude" else [b1, b2])
        call(f"{name} books and total", "/api/v1/books?unpaged=true", auth=auth, project=ids)
        assert evidence[f"{name} books and total"] == (200, (visible, len(visible))), (
            name, evidence[f"{name} books and total"], visible,
        )
        call(f"{name} series and total", "/api/v1/series?size=1", auth=auth, project=ids)
        if name != "label-exclude":
            continue
        call("mixed readlist", f"/api/v1/readlists/{mixed_list}", auth=auth,
             project=members("bookIds"))
        call("mixed collection", f"/api/v1/collections/{mixed_collection}", auth=auth,
             project=members("seriesIds"))
        call("empty collection", f"/api/v1/collections/{empty_collection}", auth=auth)
        status, _, group = request(host, "/api/v1/readlists", "POST", {
            "name": "W9 blocked readlist", "bookIds": [b3], "ordered": True,
        })
        assert status == 200
        blocked_list = json.loads(group)["id"]
        call("empty readlist", f"/api/v1/readlists/{blocked_list}", auth=auth)
        call("next book in series", f"/api/v1/books/{b1}/next", auth=auth,
             project=lambda body: json.loads(body)["id"])
        call("previous book in series", f"/api/v1/books/{b2}/previous", auth=auth,
             project=lambda body: json.loads(body)["id"])
        assert evidence["next book in series"] == (200, b2)
        assert evidence["previous book in series"] == (200, b1)
        call("next restricted readlist member", f"/api/v1/readlists/{ordered_list}/books/{b1}/next",
             auth=auth, project=lambda body: json.loads(body)["id"])
        call("visible readlist sibling", f"/api/v1/readlists/{ordered_list}/books/{b1}/previous",
             auth=auth, project=lambda body: json.loads(body)["id"])
        for suffix in ("", "/pages", "/pages/1", "/pages/1/thumbnail", "/thumbnail",
                       "/thumbnails", "/file", "/file/anything.cbz", "/next", "/readlists"):
            call(f"restricted book {suffix or 'detail'}", f"/api/v1/books/{b3}{suffix}", auth=auth)
        for suffix in ("", "/books", "/thumbnail", "/thumbnails", "/file", "/collections"):
            call(f"restricted series {suffix or 'detail'}", f"/api/v1/series/{s2}{suffix}", auth=auth)
        def zip_entries(body):
            with zipfile.ZipFile(io.BytesIO(body)) as archive:
                assert archive.testzip() is None
                return archive.namelist()

        call("readlist ZIP members", f"/api/v1/readlists/{mixed_list}/file", auth=auth,
             project=zip_entries)
        assert evidence["readlist ZIP members"] == (200, ["1 - Issue 1.cbz"]), evidence["readlist ZIP members"]
        call("series ZIP members", f"/api/v1/series/{s1}/file", auth=auth,
             project=lambda body: sorted(zip_entries(body)))
        assert evidence["series ZIP members"] == (200, ["Issue 1.cbz", "Issue 2.cbz"]), evidence["series ZIP members"]
        call("search and total", "/api/v1/books/list?unpaged=true", method="POST",
             data={"fullTextSearch": "W9fixture"}, auth=auth, project=ids)
        assert evidence["search and total"] == (200, (sorted([b1, b2]), 2)), evidence["search and total"]
        call("v2 languages and total", "/api/v2/languages?unpaged=true", auth=auth,
             project=lambda body: (json.loads(body)["content"], json.loads(body)["totalElements"]))
        for path, expected in [
            ("/api/v1/languages", ["fr"]), ("/api/v1/sharing-labels", ["w9-allow"]),
            ("/api/v1/tags/book", ["w9-visible"]), ("/api/v1/series/release-dates", ["2010"]),
        ]:
            status, _, body = request(host, path, headers=auth)
            assert status == 200, (path, status)
            if not official:
                values = json.loads(body)
                assert set(expected) <= set(values), (path, values)
                assert not set(("ja", "w9-block", "w9-private", "2020")) & set(values), (path, values)
            print("W9 legacy facet", "JAR" if official else "Rust", path, json.loads(body))
        call("OPDS series", "/opds/v1.2/series", auth=auth, project=lambda body: (
            s1.encode() in body, s2.encode() in body,
        ))
        call("OPDS restricted series", f"/opds/v1.2/series/{s2}", auth=auth)
        call("OPDS restricted page", f"/opds/v1.2/books/{b3}/pages/1", auth=auth)

        stream = W8Stream(host, auth)
        try:
            assert stream.ready.get(timeout=23)[0] == 200
            for series in (s2, s1):
                assert request(host, f"/api/v1/series/{series}/metadata", "PATCH",
                               {"summary": "W9 SSE fixture"})[0] == 204
            seen = set()
            deadline = time.monotonic() + 5
            while s1 not in seen:
                try:
                    event, data = stream.events.get(timeout=max(0.01, deadline - time.monotonic()))
                except queue.Empty:
                    break
                if event == "SeriesChanged":
                    seen.add(data.get("seriesId"))
            assert s1 in seen and (s2 in seen) == official, ("W9 SSE scope", official, seen)
        finally:
            stream.stop.set()

    email = "w9-remember-me@example.invalid"
    status, _, body = request(host, "/api/v2/users", "POST", {"email": email, "password": PW})
    assert status in (200, 201)
    user = json.loads(body)["id"]
    auth = basic(email)
    status, headers, _ = request(host, "/api/v2/users/me?remember-me=false", headers=auth)
    assert status == 200
    assert all(not value.startswith("komga-remember-me=") for value in headers.get_all("Set-Cookie", []))
    cookie = remember_cookie(host, auth)
    assert cookie, "remember-me=true must issue a cookie"
    status, headers, _ = request(host, "/api/v1/libraries", headers={"Cookie": cookie})
    evidence["cookie on catalog route"] = (status, any(
        value.startswith("KOMGA-SESSION=") for value in headers.get_all("Set-Cookie", [])
    ))
    status, _, body = request(host, "/api/v2/users/me/authentication-activity?unpaged=true", headers=auth)
    assert status == 200
    evidence["remember-me login activity"] = (status, any(
        item["source"] == "RememberMe" and item["success"] for item in json.loads(body)["content"]
    ))
    status, headers, _ = request(host, "/api/logout", "POST", headers={"Cookie": cookie})
    evidence["logout clears remember-me"] = (status, any(
        value.lower().startswith("komga-remember-me=;") and "max-age=0" in value.lower()
        for value in headers.get_all("Set-Cookie", [])
    ))
    assert request(host, f"/api/v2/users/{user}/password", "PATCH",
                   {"password": secrets.token_urlsafe(24)})[0] == 204
    call("cookie after password change", "/api/v2/users/me", auth={"Cookie": cookie})
    return evidence


def w8_cases(host, official, shelf, fixture):
    evidence = {}
    evidence["unauthenticated SSE"] = (request(host, "/sse/v1/events", headers={})[0], None)
    reader = "w8-reader@example.invalid"
    users = "/api/v2/users"

    def call(path, method="GET", data=None, statuses=(200, 201, 202, 204), **kwargs):
        status, _, body = request(host, path, method, data, **kwargs)
        assert status in statuses, (method, path, status, body[:220])
        return json.loads(body) if body else None

    call(users, "POST", {
        "email": reader, "password": PW, "roles": ["PAGE_STREAMING"],
        "sharedLibraries": {"all": False, "libraryIds": []},
    })
    reader_user = call(users + "/me", headers=basic(reader))
    assert reader_user["sharedAllLibraries"] is False and not reader_user["sharedLibrariesIds"], reader_user
    assert "ADMIN" not in reader_user["roles"], reader_user
    reader_id = reader_user["id"]
    admin_id = call(users + "/me")["id"]
    ids = {admin_id: "admin", reader_id: "reader"}

    def normalize(value):
        if isinstance(value, dict):
            return {key: normalize(item) for key, item in value.items()}
        if isinstance(value, list):
            return list(map(normalize, value))
        return ids.get(value, value)

    def normalized(events):
        return sorted({json.dumps([name, normalize(data)], sort_keys=True)
                       for name, data in events})

    def collect(stream, keep):
        return normalized((name, data) for name, data in stream.drain() if keep(name, data))

    def record_both(label, keep, *, library_scoped=False, wait=0.5):
        time.sleep(wait)
        admin_events = collect(admin_stream, keep)
        reader_events = collect(reader_stream, keep)
        evidence[label] = (200, admin_events)
        if library_scoped:
            expected = admin_events if official else []
            evidence[label + " reader policy"] = (200, reader_events == expected)
        else:
            evidence[label + " reader"] = (200, reader_events)

    def identity(path, key, value):
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            content = call(path)
            for item in content if isinstance(content, list) else content["content"]:
                if item.get(key) == value:
                    return item
            time.sleep(0.2)
        raise AssertionError((path, key, value))

    with ExitStack() as cleanup:
        admin_stream, reader_stream = W8Stream(host, basic(ADMIN)), W8Stream(host, basic(reader))
        cleanup.callback(reader_stream.stop.set)
        cleanup.callback(admin_stream.stop.set)
        for label, stream in (("admin stream", admin_stream), ("reader stream", reader_stream)):
            evidence[label] = stream.ready.get(timeout=23)
        if any(evidence[label] != (200, "text/event-stream") for label in ("admin stream", "reader stream")):
            return evidence

        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            try:
                name, data = admin_stream.events.get(timeout=max(0.01, deadline - time.monotonic()))
            except queue.Empty:
                break
            if name == "TaskQueueStatus":
                count, counts = data.get("count"), data.get("countByType")
                evidence["admin queue DTO"] = (200, (
                    sorted(data), isinstance(count, int), isinstance(counts, dict)
                    and all(isinstance(n, int) for n in counts.values())
                    and sum(counts.values()) == count,
                ))
                break
        evidence["reader queue filter"] = (200, collect(reader_stream, lambda name, _: name == "TaskQueueStatus"))

        folder = shelf / "Series"
        folder.mkdir(parents=True)
        with zipfile.ZipFile(folder / "First.cbz", "w", zipfile.ZIP_DEFLATED) as book_file:
            book_file.writestr("01.png", w6b_image(109))
        request_body = {"name": "W8 Events", "root": str(shelf), "emptyTrashAfterScan": False}
        library = call("/api/v1/libraries", "POST", request_body)["id"]
        ids[library] = "library"
        base = "/api/v1/libraries/" + library
        call(base + "/scan", "POST")
        series = identity(f"/api/v1/series?library_id={library}", "name", "Series")["id"]
        book = identity(f"/api/v1/series/{series}/books", "name", "First")["id"]
        ids.update({series: "series", book: "book"})
        def keep_catalog(name, data):
            return data.get("libraryId") == library

        # Java runs cover generation as a separate task after analysis.
        admin_scan = []
        pending = {"LibraryAdded", "SeriesAdded", "SeriesChanged",
                   "BookAdded", "BookChanged", "ThumbnailBookAdded"}
        deadline = time.monotonic() + 15
        while pending and time.monotonic() < deadline:
            try:
                name, data = admin_stream.events.get(timeout=max(0.01, deadline - time.monotonic()))
            except queue.Empty:
                break
            admin_scan.append((name, data))
            if keep_catalog(name, data) or data.get("bookId") == book:
                pending.discard(name)

        # Allow the second HTTP stream to consume the final frame.
        time.sleep(0.5)

        def scan_events(events):
            catalog = [(name, data) for name, data in events if keep_catalog(name, data)]
            covers = [(name, data) for name, data in events
                      if name == "ThumbnailBookAdded" and data.get("bookId") == book]
            return normalized(catalog), normalized(covers)

        admin_catalog, admin_covers = scan_events(admin_scan + admin_stream.drain())
        reader_catalog, reader_covers = scan_events(reader_stream.drain())
        evidence["create and scan"] = (200, admin_catalog)
        evidence["create and scan reader policy"] = (200, reader_catalog == (admin_catalog if official else []))
        evidence["scan generated thumbnail"] = (200, admin_covers)
        evidence["scan generated thumbnail reader"] = (200, reader_covers)

        call(f"/api/v1/series/{series}/metadata", "PATCH", {"title": "W8 Title"})
        record_both("series metadata", lambda name, data: name == "SeriesChanged" and data.get("seriesId") == series,
                    library_scoped=True)
        def progress_event(name, data):
            return name.startswith("ReadProgress") and data.get("userId") == admin_id

        call(f"/api/v1/books/{book}/read-progress", "PATCH", {"completed": True})
        record_both("mark read", progress_event)
        call(f"/api/v1/books/{book}/read-progress", "DELETE")
        record_both("mark unread", progress_event)
        call(f"/api/v1/series/{series}/read-progress", "POST")
        record_both("mark series read", progress_event)
        call(f"/api/v1/series/{series}/read-progress", "DELETE")
        record_both("mark series unread", progress_event)

        boundary = "komga-w8-fixture"
        raw = (f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="cover.png"\r\n'
               'Content-Type: image/png\r\n\r\n').encode() + png + f"\r\n--{boundary}--\r\n".encode()
        call(f"/api/v1/books/{book}/thumbnails", "POST", raw=raw,
             headers=basic(ADMIN) | {"Content-Type": f"multipart/form-data; boundary={boundary}"})
        record_both("upload thumbnail", lambda name, data: name.startswith("Thumbnail") and data.get("bookId") == book)

        for kind, field, member, match in (
            ("collections", "seriesIds", series, "Collection"),
            ("readlists", "bookIds", book, "ReadList"),
        ):
            group = call(f"/api/v1/{kind}", "POST",
                         {"name": "W8 " + kind, "ordered": True, field: [member]})["id"]
            ids[group] = kind
            record_both("create " + kind, lambda name, data: name.startswith(match) and group in data.values())

        source = shelf.parent / (shelf.name + "-source.cbz")
        source.write_bytes(fixture)
        ids.update({str(source): "source", str(source.resolve()): "source"})
        if not official:
            call(f"/api/rr/v1/libraries/{library}/file-writes", "PATCH", {"allowFileWrites": True})
        call("/api/v1/books/import", "POST",
             {"copyMode": "COPY", "books": [{"sourceFile": str(source), "seriesId": series,
                                            "destinationName": "Imported"}]})
        imported = identity(f"/api/v1/series/{series}/books", "name", "Imported")["id"]
        ids[imported] = "imported"
        record_both("import book", lambda name, data: name == "BookImported")

        for item in folder.glob("*.cbz"):
            item.unlink()
        call(base + "/scan", "POST")
        record_both("scan missing files", keep_catalog, library_scoped=True, wait=1.5)
        call(base + "/empty-trash", "POST")
        record_both("empty trash", keep_catalog, library_scoped=True, wait=1.5)

        call(f"{users}/{reader_id}", "DELETE")
        record_both("delete user", lambda name, data: name == "SessionExpired" and data.get("userId") == reader_id)

    if official:
        for label in ("create and scan", "scan generated thumbnail", "series metadata",
                      "mark read", "mark unread", "mark series read", "mark series unread",
                      "upload thumbnail", "create collections", "create readlists", "import book",
                      "scan missing files", "empty trash", "delete user reader", "admin queue DTO"):
            assert evidence.get(label, (None, None))[1], (label, evidence)
        for label in ("create and scan", "series metadata", "scan missing files", "empty trash"):
            assert evidence[label + " reader policy"] == (200, True), (label, evidence)
        for label in ("reader queue filter", "mark read reader", "mark unread reader",
                      "mark series read reader", "mark series unread reader", "import book reader",
                      "delete user"):
            assert evidence[label] == (200, []), (label, evidence[label])
    return evidence


def w6b_cases(host, official, shelf):
    evidence = {}
    endpoint = "/api/v1/page-hashes"
    legacy_hash = "fixture-legacy-hash"

    def call(name, path="", *, method="GET", data=None, auth=None, project=None):
        status, headers, body = request(host, endpoint + path, method, data, auth)
        evidence[name] = (status, project(headers, body) if project and status == 200 else None)
        return status, body

    def page(raw, item):
        result = json.loads(raw)
        result["content"] = [item(row) for row in result["content"]]
        return result

    def known(row):
        return {k: v for k, v in row.items() if k not in ("hash", "created", "lastModified")} | {
            "fields": sorted(row),
            "timestamps": all(row[k] and "T" in row[k] for k in ("created", "lastModified")),
        }

    call("imported legacy known hash", "?action=IGNORE&sort=hash",
         project=lambda _, raw: page(raw, lambda row: known(row) | {"legacy": row["hash"] == legacy_hash}))
    call("requires admin", auth=basic(LIMITED))
    call("invalid action filter", "?action=missing")
    for query, label in (
        ("action=", "empty action filter"),
        ("action=IGNORE,DELETE_MANUAL", "comma separated actions"),
        ("action=IGNORE&action=DELETE_AUTO", "repeated action filter"),
        ("action=IGNORE,", "trailing empty action filter"),
    ):
        call(label, f"?{query}", project=lambda _, raw: page(raw, known))
    call("blank hash", method="PUT", data={"hash": "  ", "action": "IGNORE"})
    call("missing known thumbnail", f"/{legacy_hash}/thumbnail")
    call("missing unknown thumbnail", "/unknown/missing/thumbnail")
    call("missing matches", "/missing?page=1&size=1", project=lambda _, raw: json.loads(raw))
    call("missing delete-all", "/missing/delete-all", method="POST")

    folder = shelf / "Series"
    folder.mkdir(parents=True)
    for book in ("First", "Second"):
        with zipfile.ZipFile(folder / f"{book}.cbz", "w", zipfile.ZIP_DEFLATED) as archive:
            archive.writestr("01.png", png)
            archive.writestr("02-page.png", w6b_image(20 if book == "First" else 80))
            archive.writestr("notes.txt", "keep")
    status, _, body = request(host, "/api/v1/libraries", "POST", {
        "name": "W6b " + shelf.name, "root": str(shelf), "hashPages": True,
    })
    assert status == 200, (status, body[:220])
    library = json.loads(body)["id"]
    if not official:
        assert request(host, f"/api/rr/v1/libraries/{library}/file-writes",
                       "PATCH", {"allowFileWrites": True})[0] == 204
    scan = f"/api/v1/libraries/{library}/scan"

    def ready(count):
        status, _, raw = request(host, "/api/v1/books/list?unpaged=true", "POST", {
            "condition": {"allOf": [
                {"libraryId": {"operator": "is", "value": library}},
                {"mediaStatus": {"operator": "is", "value": "READY"}},
            ]},
        })
        assert status == 200, raw
        return len(json.loads(raw)["content"]) == count

    # Komga hashes pages in a separate scan task. Wait for READY before
    # requesting another scan so the hash task sees the analyzed books.
    assert wait_w6b(lambda: ready(2)), "W6b fixture books were not analyzed"
    assert request(host, scan, "POST")[0] == 202
    for _ in range(120):
        status, _, body = request(host, endpoint + "/unknown?sort=matchCount,desc")
        if status != 200 or json.loads(body)["content"]:
            break
        time.sleep(0.25)
    status, body = call("unknown counts", "/unknown?sort=matchCount,desc",
                        project=lambda _, raw: page(raw, lambda row: {
                            "fields": sorted(row), "matches": row["matchCount"], "positiveSize": row["size"] > 0,
                        }))
    rows = json.loads(body)["content"] if status == 200 else []
    if official:
        assert len(rows) == 1 and rows[0]["matchCount"] == 2, rows
    duplicate = rows[0]["hash"] if rows else "missing"
    unknown = f"/unknown/{duplicate}/thumbnail"
    match = f"/{duplicate}"

    def match_row(row):
        return {k: v for k, v in row.items() if k not in ("bookId", "url")} | {
            "fields": sorted(row), "book": Path(row["url"]).name, "hasBookId": bool(row["bookId"]),
        }

    status, body = call("matches", match + "?sort=url,asc&sort=pageNumber,desc",
                        project=lambda _, raw: page(raw, match_row))
    matches = json.loads(body)["content"] if status == 200 else []
    if official:
        assert [row["pageNumber"] for row in matches] == [1, 1], matches
    call("matches page 2", match + "?sort=url,asc&page=1&size=1",
         project=lambda _, raw: page(raw, match_row))
    call("unknown raw image", unknown, project=lambda h, raw: (h["Content-Type"], raw == png))
    jpeg = lambda headers, raw: (headers["Content-Type"], raw.startswith(b"\xff\xd8"))
    call("unknown resized image", unknown + "?resize=20", project=jpeg)
    for action, size in (("DELETE_MANUAL", 123), ("DELETE_AUTO", 999), ("DELETE_MANUAL", 777)):
        call(f"put {action} size {size}", method="PUT",
             data={"hash": duplicate, "size": size, "action": action})
        call(f"filter {action} size {size}", f"?action={action}&sort=deleteSize,desc",
             project=lambda _, raw: page(raw, known))
    call("known thumbnail", match + "/thumbnail", project=jpeg)
    call("unknown excludes known", "/unknown", project=lambda _, raw: json.loads(raw))
    if matches:
        call("delete-match", match + "/delete-match", method="POST", data=matches[0])
        wait_for_w6b_pages(folder / "First.cbz", 1)
        call("matches after deletion", match, project=lambda _, raw: page(raw, match_row))
    call("delete-all", match + "/delete-all", method="POST")
    if matches:
        wait_for_w6b_pages(folder / "Second.cbz", 1)
    call("known after deletions", "?action=DELETE_MANUAL",
         project=lambda _, raw: page(raw, known))
    call("known thumbnail survives deletion", match + "/thumbnail", project=jpeg)
    evidence["remaining entries"] = (200, [
        zipfile.ZipFile(book).namelist() for book in sorted(folder.glob("*.cbz"))
    ])
    third = folder / "Third.zip"
    with zipfile.ZipFile(third, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("01.png", png)
        archive.writestr("02.png", png)
        archive.writestr("03.png", w6b_image(155))
    assert request(host, scan, "POST")[0] == 202
    assert wait_w6b(lambda: ready(3)), "Third.zip was not analyzed"
    assert request(host, scan, "POST")[0] == 202

    def match_count(count):
        status, _, raw = request(host, endpoint + match)
        return status == 200 and json.loads(raw)["totalElements"] == count

    if matches:
        assert wait_w6b(lambda: match_count(2)), "Third.zip was not hashed"
        call("mark repeated pages for automatic deletion", method="PUT",
             data={"hash": duplicate, "action": "DELETE_AUTO"})
        assert request(host, scan, "POST")[0] == 202
        wait_for_w6b_pages(third, 1)
        wait_w6b(lambda: match_count(0))
        call("auto deletion counts one rewrite per hash", "?action=DELETE_AUTO",
             project=lambda _, raw: page(raw, known))

    def third_book():
        status, _, raw = request(host, "/api/v1/books/list", "POST", {
            "condition": {"libraryId": {"operator": "is", "value": library}},
        })
        assert status == 200
        return next((row for row in json.loads(raw)["content"] if row["name"] == "Third"), None)

    assert wait_w6b(third_book), "Third.zip was not registered"
    book_id = third_book()["id"]
    status, _, raw = request(host, f"/api/v1/libraries/{library}", "PUT",
                             {"repairExtensions": True})
    assert status == 204, raw
    repaired = third.with_suffix(".cbz")
    wait_w6b(lambda: repaired.is_file() and third_book() and third_book()["url"].endswith(".cbz"))
    evidence["extension repair keeps book ID"] = (200, (
        repaired.is_file(), not third.exists(), third_book()["id"] == book_id,
    ))
    return evidence


def m2b1_cases(host, official, shelf):
    evidence = {}
    folder = shelf / "Series"
    folder.mkdir(parents=True)
    images = [("10.png", rar_png(120)), ("2.png", rar_png(40))]
    generate_rar(folder / "Rar.cbr", 4, images)
    with zipfile.ZipFile(folder / "Zip.cbz", "w") as archive:
        for name, data in images:
            archive.writestr(name, data)
    status, _, body = request(host, "/api/v1/libraries", "POST", {
        "name": "M2b-1 " + shelf.name, "root": str(shelf), "analyzeDimensions": True,
    })
    assert status == 200, (status, body[:220])
    library = json.loads(body)["id"]

    books = {}
    def ready():
        status, _, body = request(host, "/api/v1/books/list?unpaged=true", "POST", {
            "condition": {"libraryId": {"operator": "is", "value": library}},
        })
        assert status == 200, body
        books.update((book["name"], book) for book in json.loads(body)["content"])
        return len(books) == 2 and all(
            book["media"]["status"] not in ("UNKNOWN", "OUTDATED") for book in books.values()
        )

    assert wait_w6b(ready), books
    for name, book in sorted(books.items()):
        path = f"/api/v1/books/{book['id']}"
        evidence[name + " analysis"] = (200, {
            key: book["media"][key] for key in ("status", "mediaType", "pagesCount")
        })
        def call(label, suffix, method="GET", data=None, headers=None, project=None):
            status, h, body = request(host, path + suffix, method, data, headers)
            evidence[name + " " + label] = (status, project(h, body) if status == 200 and project else None)
            return status, h, body

        def manifest(h, body):
            data = json.loads(body)
            def normalize(value):
                if isinstance(value, dict):
                    return {k: normalize(v) for k, v in value.items() if k != "modified"}
                if isinstance(value, list):
                    return [normalize(v) for v in value]
                if isinstance(value, str) and value.startswith(host):
                    return value.replace(host, "", 1).replace(book["id"], "BOOK")
                return value

            return {"type": h.get("Content-Type"), "manifest": normalize(data)}

        for route in ("/manifest", "/manifest/divina"):
            call(route, route, project=manifest)
        raw = "/pages/1/raw"
        original = "/pages/1?contentNegotiation=false"
        if official:
            assert request(host, path + raw)[0] == 400, "Upstream raw was expected to require PDF"
        route = original if official else raw
        status, headers, raw_bytes = call("raw", route, project=lambda h, body: {
            "sameBytes": body == images[1][1], "type": h.get("Content-Type"),
            "cache": h.get("Cache-Control"), "etag": h.get("ETag"),
            "modified": bool(h.get("Last-Modified")), "csp": h.get("Content-Security-Policy"),
            "disposition": h.get("Content-Disposition"),
        })
        if status == 200 and headers.get("ETag"):
            assert raw_bytes == images[1][1], "Expected the original first page"
            call("conditional raw", route,
                 headers=basic(ADMIN) | {"If-None-Match": headers["ETag"]})
            call("unmodified raw", route,
                 headers=basic(ADMIN) | {"If-Modified-Since": headers["Last-Modified"]})
        else:
            evidence[name + " conditional raw"] = (0, None)
            evidence[name + " unmodified raw"] = (0, None)
        call("raw invalid page", "/pages/99" if official else "/pages/99/raw")
        call("no progression", "/progression")
        payload = {"modified": "2026-01-02T00:00:00Z", "device": {"id": "d1", "name": "Fixture"},
                   "locator": {"href": "2.png", "type": "image/png", "locations": {"position": 1}}}
        call("write progression", "/progression", "PUT", payload)
        call("read progression", "/progression", project=lambda h, body: json.loads(body))
        call("stale progression", "/progression", "PUT", payload)
        call("legacy reads position", "", project=lambda h, body: (json.loads(body).get("readProgress") or {}).get("page"))
        call("legacy completes book", "/read-progress", "PATCH", {"completed": True})
        def legacy_progression(_, body):
            data = json.loads(body)
            position = data["locator"].get("locations", {}).get("position")
            if official:
                assert data["locator"] == {}
                _, _, detail = request(host, path)
                position = json.loads(detail)["readProgress"]["page"]
            return {"device": data["device"], "position": position}

        call("progression after legacy write", "/progression", project=legacy_progression)
    return evidence



def jpeg_dimensions(body):
    # JPEG segments before the scan contain the encoded dimensions.
    assert body.startswith(b"\xff\xd8"), body[:20]
    pos = 2
    while pos + 9 < len(body):
        assert body[pos] == 255, body[pos:pos + 12]
        marker = body[pos + 1]
        if marker in (0xc0, 0xc1, 0xc2):
            return [int.from_bytes(body[pos + 7:pos + 9], "big"),
                    int.from_bytes(body[pos + 5:pos + 7], "big")]
        pos += 2 + int.from_bytes(body[pos + 2:pos + 4], "big")
    raise AssertionError("JPEG frame header missing")


def pdf_page_count(raw):
    import re
    import zlib

    page = rb"/Type\s*/Page\b"
    count = len(re.findall(page, raw))
    # PDFBox saves pages in compressed PDF object streams.
    for obj in re.finditer(rb"(?ms)^\d+ \d+ obj\r?\n(.*?)\r?\nstream\r?\n", raw):
        dictionary = obj[1].rsplit(b"endobj", 1)[-1]
        if not re.search(rb"/Type\s*/ObjStm\b", dictionary):
            continue
        length = int(re.search(rb"/Length\s+(\d+)", dictionary)[1])
        plain = zlib.decompress(raw[obj.end():obj.end() + length])
        count += len(re.findall(page, plain))
    return count


def m2b4_cases(host, shelf):
    evidence = {}

    def call(path, method="GET", data=None, statuses=(200,)):
        code, _, raw = request(host, path, method, data)
        assert code in statuses, (path, code, raw[:240])
        return json.loads(raw) if raw else None

    def record(label, value):
        evidence[label] = (200, value)

    for enabled in (False, True):
        root = shelf / ("On" if enabled else "Off")
        generate_epub(root / "EPUB", metadata=True)
        generate_barcode(root / "Comics")
        generate_epub(root / "Mixed", metadata=True)
        for name in ("Fixed", "Nav", "Ncx", "Images", "Kepub"):
            fixture = root / "Mixed" / f"{name}.epub"
            if name in ("Fixed", "Nav", "Ncx"):
                fixture.rename(fixture.with_name(f"Mixed {name}.epub"))
            else:
                fixture.unlink()
        (root / "Mixed" / "Comic.cbz").write_bytes((root / "Comics" / "Priority.cbz").read_bytes())
        for variant in ("Broken", "Oversized"):
            folder = root / variant
            folder.mkdir()
            (folder / f"{variant}.cbz").write_bytes((root / "Comics" / "Absent.cbz").read_bytes())
            (folder / "series.json").write_bytes(b"{" if variant == "Broken" else b" " * (1024 * 1024 + 1))
        mylar = {"metadata": {
            "type": "comic", "publisher": "Mylar Press", "name": "Mylar Fixture",
            "comicid": "123", "year": 2024, "volume": 2, "booktype": "Print",
            "comic_image": "unused.png", "total_issues": 18, "publication_run": "2024",
            "status": "Continuing", "age_rating": "12+", "description_text": "Plain", "description_formatted": "Formatted",
        }}
        (root / "EPUB" / "series.json").write_text(json.dumps(mylar))
        library = call("/api/v1/libraries", "POST", {
            "name": "M2b-4 " + root.name, "root": str(root), "scanEpub": True,
            "importEpubBook": enabled, "importEpubSeries": enabled,
            "importMylarSeries": enabled, "importBarcodeIsbn": enabled,
            "importComicInfoBook": True, "importComicInfoSeries": True,
        })["id"]
        books = {}

        def ready():
            page = call("/api/v1/books/list?unpaged=true", "POST", {
                "condition": {"libraryId": {"operator": "is", "value": library}},
            })
            books.update((item["name"], item) for item in page["content"])
            return len(page["content"]) == 18 and all(
                item["media"]["status"] == "READY" for item in page["content"]
            )

        assert wait_w6b(ready), ("M2b-4 ready", root, list(books))
        nav_id, series_id = books["Nav"]["id"], books["Nav"]["seriesId"]
        book_path = f"/api/v1/books/{nav_id}"
        series_path = f"/api/v1/series/{series_id}"
        mixed_path = f"/api/v1/series/{books['Mixed Nav']['seriesId']}"
        # Book analysis can finish before background series metadata settles.
        mixed_title = "Fixture Collection" if enabled else "Comic Series"
        assert wait_w6b(lambda: call(mixed_path)["metadata"]["title"] == mixed_title)
        if enabled:
            assert wait_w6b(lambda: call(series_path)["metadata"]["title"] == "Mylar Fixture (2024)")
            assert wait_w6b(lambda: len(call(mixed_path)["metadata"]["genres"]) >= 3)
        book = call(book_path)["metadata"]
        series = call(series_path)["metadata"]
        record(root.name + " EPUB book", {
            **{field: book[field] for field in ("title", "summary", "releaseDate", "isbn", "tags")},
            "number": book["number"] if enabled and book["title"].startswith("Zephyrlantern") else None,
            "numberSort": book["numberSort"] if enabled and book["title"].startswith("Zephyrlantern") else None,
            "authors": sorted((item["role"], item["name"]) for item in book["authors"]),
        })
        record(root.name + " EPUB/Mylar series", {
            **{field: series[field] for field in (
                "title", "titleSort", "status", "summary", "publisher", "language",
                "readingDirection", "totalBookCount", "ageRating",
            )}, "genres": sorted(series["genres"]),
        })
        mixed = call(mixed_path)["metadata"]
        record(root.name + " mixed ComicInfo and EPUB", [
            mixed["title"], mixed["publisher"], sorted(mixed["genres"]),
        ])
        for variant in ("Broken", "Oversized"):
            issue = books[variant]
            metadata = call(f"/api/v1/series/{issue['seriesId']}")["metadata"]
            record(root.name + " Mylar " + variant, [issue["media"]["status"], metadata["title"]])
        for name in ("Last", "First", "Invalid", "Absent", "Middle", "PageOrder", "Priority"):
            barcode_book = call(f"/api/v1/books/{books[name]['id']}")["metadata"]
            record(root.name + " barcode " + name, barcode_book["isbn"])
        search_path = f"/api/v1/books?search=Zephyrlantern&library_id={library}&unpaged=true"

        def search_names():
            return sorted(item["name"] for item in call(search_path)["content"])

        if enabled:
            expected = ["Fixed", "Images", "Kepub", "Mixed Fixed", "Mixed Nav", "Mixed Ncx", "Nav", "Ncx"]
            # The JAR indexes metadata asynchronously after the book becomes READY.
            assert wait_w6b(lambda: search_names() == expected), search_names()
        record(root.name + " search", search_names())
        if not enabled:
            continue

        # Replace the OPF in place while preserving the EPUB ZIP entry layout.
        changed = root / "Mixed" / "Mixed Nav.epub"
        replacement = changed.with_suffix(".tmp")
        with zipfile.ZipFile(changed) as source, zipfile.ZipFile(replacement, "w") as target:
            for entry in source.infolist():
                content = source.read(entry)
                if entry.filename == "OPS/book.opf":
                    content = content.replace(b"Zephyrlantern Nav", b"Revised synthetic title")
                target.writestr(entry, content)
        replacement.replace(changed)
        call(f"/api/v1/libraries/{library}/scan?deep=true", "POST", statuses=(202,))
        mixed_book_path = f"/api/v1/books/{books['Mixed Nav']['id']}"
        assert wait_w6b(lambda: call(mixed_book_path)["metadata"]["title"] == "Revised synthetic title")
        record("Updated EPUB triggers import", call(mixed_book_path)["metadata"]["title"])

        barcode_path = f"/api/v1/books/{books['Last']['id']}"
        for path, patch in (
            (barcode_path, {"isbn": "9780140328721", "isbnLock": True}),
            (book_path, {"title": "Locked book", "titleLock": True}),
            (series_path, {"title": "Locked series", "titleLock": True}),
        ):
            call(path + "/metadata", "PATCH", patch, (204,))
        stream = W8Stream(host, basic(ADMIN))
        try:
            assert stream.ready.get(timeout=23)[0] == 200
            mylar["metadata"]["description_formatted"] = "Refreshed sidecar"
            (root / "EPUB" / "series.json").write_text(json.dumps(mylar))
            for path in (book_path, series_path, barcode_path):
                call(path + "/metadata/refresh", "POST", statuses=(202,))
            ids = {"BookChanged": ("bookId", nav_id), "SeriesChanged": ("seriesId", series_id)}
            seen = set()
            deadline = time.monotonic() + 10
            while len(seen) < 2 and time.monotonic() < deadline:
                try:
                    event, data = stream.events.get(timeout=0.3)
                except queue.Empty:
                    continue
                if event in ids and data.get(ids[event][0]) == ids[event][1]:
                    visible = (call(book_path)["metadata"]["title"] == "Locked book" if event == "BookChanged"
                               else call(series_path)["metadata"]["summary"] == "Refreshed sidecar")
                    if visible:
                        seen.add(event)
            record("Refresh SSE with committed metadata", sorted(seen))
            assert wait_w6b(lambda: call(series_path)["metadata"]["summary"] == "Refreshed sidecar")
            record("Refresh keeps locks and imports sidecar", [
                call(book_path)["metadata"]["title"], call(series_path)["metadata"]["title"],
                call(series_path)["metadata"]["summary"], call(barcode_path)["metadata"]["isbn"],
            ])
            first_id = books["First"]["id"]
            first = f"/api/v1/books/{first_id}"
            call(f"/api/v1/libraries/{library}", "PATCH", {"importBarcodeIsbn": False}, (204,))
            stream.drain()
            call(first + "/metadata/refresh", "POST", statuses=(202,))
            refreshed = False
            deadline = time.monotonic() + 10
            while not refreshed and time.monotonic() < deadline:
                try:
                    event, data = stream.events.get(timeout=0.3)
                except queue.Empty:
                    continue
                refreshed = event == "BookChanged" and data.get("bookId") == first_id
            record("Disabled barcode import preserves prior ISBN", [
                refreshed, call(first)["metadata"]["isbn"],
            ])
        finally:
            stream.stop.set()
    return evidence


def m2b3_font_directory(directory, *, reject_symlinks=False):
    source = Path(__file__).resolve().parents[2] / "crates/server/assets/fonts/OpenDyslexic/OpenDyslexic-Regular.woff"
    family = directory / "Fixture Family"
    family.mkdir(parents=True)
    (family / "Fixture-Regular.WOFF").write_bytes(source.read_bytes())
    (family / "ignored.txt").write_text("synthetic non-font")
    if reject_symlinks:
        (family / "Unlisted.woff").symlink_to(source)


def m2b3_seed(host, shelf, *, adversarial=False, large=False):
    generate_epub(shelf / "Series", adversarial=adversarial, large=large)
    for name in ("Entity", "Traversal", "Large"):
        book = shelf / "Series" / f"{name}.epub"
        if book.exists():
            separate = shelf / name
            separate.mkdir()
            book.rename(separate / book.name)
    status, _, raw = request(host, "/api/v1/libraries", "POST", {
        "name": "M2b-3 " + shelf.name, "root": str(shelf), "scanEpub": True,
        "hashPages": True, "analyzeDimensions": True,
        "importEpubBook": False, "importEpubSeries": False,
    })
    assert status == 200, (status, raw)
    library = json.loads(raw)["id"]
    books = {}

    def ready():
        code, _, payload = request(host, "/api/v1/books/list?unpaged=true", "POST", {
            "condition": {"libraryId": {"operator": "is", "value": library}},
        })
        assert code == 200, payload
        books.update((book["name"], book) for book in json.loads(payload)["content"])
        return len(books) == 5 + 2 * adversarial + large and all(
            book["media"]["status"] not in ("UNKNOWN", "OUTDATED") for book in books.values()
        )

    assert wait_w6b(ready), ("EPUB analysis incomplete",
                             {name: book["media"] for name, book in books.items()})
    return books


def m2b3_cases(host, books):
    evidence = {}

    def call(label, path, *, method="GET", data=None, headers=None, project=None):
        code, response, raw = request(host, path, method, data, headers, timeout=45)
        evidence[label] = (code, project(response, raw) if code == 200 and project else None)
        return code, response, raw

    def json_payload(headers, raw):
        return [headers.get("Content-Type"), json.loads(raw)]

    def manifest(headers, raw, book_id):
        data = json.loads(raw)
        data["metadata"].pop("modified", None)
        return [headers.get("Content-Type"), json.loads(
            json.dumps(data).replace(host, "").replace(book_id, "BOOK")
        )]

    for name, book in books.items():
        url = f"/api/v1/books/{book['id']}"
        call(name + " analyzed media", url,
             project=lambda _, raw: json.loads(raw)["media"])
        code, positions_headers, _ = call(name + " full positions", url + "/positions", project=json_payload)
        if code == 200:
            for request_header, response_header in (
                ("If-Modified-Since", "Last-Modified"), ("If-None-Match", "ETag"),
            ):
                call(name + " positions " + request_header, url + "/positions",
                     headers=basic(ADMIN) | {request_header: positions_headers[response_header]})
        for suffix in ("", "/epub", "/divina"):
            call(name + " manifest" + suffix, url + "/manifest" + suffix,
                 project=lambda headers, raw: manifest(headers, raw, book["id"]))
        match_headers = None
        resource_etag = None
        for suffix in ("OPS/one.xhtml", "OPS/unlisted.txt", "OPS/%2e%2e/mimetype"):
            code, headers, _ = call(name + " resource " + suffix, url + "/resource/" + suffix,
                                    project=lambda h, b: (h.get("Content-Type"), h.get("Cache-Control"),
                                                          h.get("Content-Disposition"), b.decode()))
            if suffix == "OPS/one.xhtml" and code == 200:
                assert headers.get("Content-Security-Policy") == "script-src 'none'; object-src 'none';"
                match_headers = basic(ADMIN) | {"If-Modified-Since": headers["Last-Modified"]}
                resource_etag = headers["ETag"]
        if match_headers:
            code, headers, _ = call(name + " resource conditional", url + "/resource/OPS/one.xhtml",
                                    headers=match_headers)
            assert code == 304 and headers.get("Content-Security-Policy") == "script-src 'none'; object-src 'none';"
            code, headers, _ = call(name + " resource conditional ETag", url + "/resource/OPS/one.xhtml",
                                    headers=basic(ADMIN) | {"If-None-Match": resource_etag})
            assert code == 304 and headers.get("Content-Security-Policy") == "script-src 'none'; object-src 'none';"
        if name == "Nav":
            call("Nav URL-encoded asset", url + "/resource/OPS/style%20sheet.css",
                 project=lambda h, b: [h.get("Content-Type"), b.decode()])
            call("Nav EPUB font anonymous", url + "/resource/OPS/reader.woff", headers={},
                 project=lambda h, b: [h.get("Content-Type"), hashlib.sha256(b).hexdigest()])
        if name == "Images":
            for suffix in ("/pages/1", "/pages/1/thumbnail", "/thumbnail"):
                call(name + suffix, url + suffix,
                     project=lambda h, b: (h.get("Content-Type"), b.startswith(b"\x89PNG") or b.startswith(b"\xff\xd8")))
            call(name + " legacy progression write", url + "/read-progress", method="PATCH",
                 data={"page": 1})
            call(name + " legacy progression read", url + "/progression",
                 project=lambda _, raw: json.loads(raw)["locator"])
        if name == "Kepub":
            call(name + " progression write", url + "/progression", method="PUT", data={
                "modified": "2099-01-01T00:00:00Z", "device": {"id": "test", "name": "Fixture"},
                "locator": {"href": "OPS/one.xhtml#start", "type": "test/type",
                            "locations": {"progression": 0.25, "totalProgression": 0.99, "position": 2}},
            })
            call(name + " progression read", url + "/progression", project=json_payload)
            call(name + " progression legacy page", url,
                 project=lambda _, raw: {k: json.loads(raw)["readProgress"][k] for k in ("page", "completed")})

    call("font families", "/api/v1/fonts/families", project=lambda h, b: sorted(json.loads(b)))
    for family, names in (
        ("OpenDyslexic", ("css", "OpenDyslexic-Regular.woff", "%2e%2e%2foutside.woff")),
        ("Fixture%20Family", ("css", "Fixture-Regular.WOFF", "ignored.txt")),
    ):
        for suffix in names:
            call("font " + family + "/" + suffix, f"/api/v1/fonts/resource/{family}/{suffix}", headers={},
                 project=lambda h, b: [h.get("Content-Type"), h.get("Content-Disposition"),
                                      b.decode() if suffix == "css" else hashlib.sha256(b).hexdigest()])
    return evidence


def m2b3_compare(opts, java_host, rust_host, rust_proc, old_dir, root, target):
    java_books = m2b3_seed(java_host, root / "epub-java")
    rust_books = m2b3_seed(rust_host, root / "epub-rust", adversarial=True, large=True)
    java = m2b3_cases(java_host, java_books)
    rust = m2b3_cases(rust_host, {name: rust_books[name] for name in java_books})
    with closing(sqlite3.connect(target)) as db:
        hashes = db.execute(
            "SELECT file_hash,hash_version FROM book_page WHERE book_id=? ORDER BY page_number",
            (rust_books["Images"]["id"],),
        ).fetchall()
    assert len(hashes) == 2 and all(len(digest) == 32 and version == "rr-v1" for digest, version in hashes), hashes
    assert rust_books["Entity"]["media"]["status"] == "ERROR", rust_books["Entity"]["media"]
    traversal = f"/api/v1/books/{rust_books['Traversal']['id']}/resource/"
    for path in ("%2e%2e%2foutside.xhtml", "%2fOPS/one.xhtml", "OPS/%5c../one.xhtml",
                 "OPS/%252e%252e/mimetype", "OPS/../mimetype", "OPS//one.xhtml"):
        assert request(rust_host, traversal + path)[0] in (400, 404), path
    url = f"/api/v1/books/{rust_books['Nav']['id']}/resource/OPS/one.xhtml"
    assert request(rust_host, url, headers={})[0] == 401
    assert request(rust_host, url, headers=basic(LIMITED))[0] == 403

    assert request(rust_host, "/api/v1/fonts/resource/Fixture%20Family/Unlisted.woff", headers={})[0] == 404

    # Compare the analyzed Kotlin EPUBs through a separate, offline imported catalog.
    snapshot = root / "epub-snapshot.sqlite"
    with (closing(sqlite3.connect((old_dir / "database.sqlite").as_uri() + "?mode=ro", uri=True)) as db,
          closing(sqlite3.connect(snapshot)) as dst):
        db.backup(dst)
        assert dst.execute("PRAGMA journal_mode=DELETE").fetchone()[0] == "delete"
    migrated = root / "epub-migrated.sqlite"
    subprocess.run([str(opts.binary), "import-komga", "--source", str(snapshot),
                    "--target", str(migrated), "--data-dir", str(root / "epub-data")],
                   check=True, stdout=subprocess.DEVNULL)
    with closing(sqlite3.connect(migrated)) as db:
        counts = db.execute("SELECT count(*) FROM epub_extension").fetchone()[0]
        assert counts == len(java_books), counts
        for name, book in java_books.items():
            positions = db.execute(
                "SELECT json_extract(payload,'$.positions') FROM epub_extension WHERE book_id=?",
                (book["id"],),
            ).fetchone()
            assert json.loads(positions[0]) == java[name + " full positions"][1][1]["positions"], name
        persisted, = db.execute(
            "SELECT locator_json FROM read_progress WHERE book_id=?", (java_books["Kepub"]["id"],),
        ).fetchone()
        assert json.loads(persisted) == java["Kepub progression read"][1][1]["locator"]

    port = local_port()
    imported_host = f"http://127.0.0.1:{port}"
    imported = start([str(opts.binary)], os.environ | {
        "KOMGA_RS_BIND_ADDR": f"127.0.0.1:{port}",
        "KOMGA_RS_DB_PATH": str(migrated),
        "KOMGA_RS_CACHE_DIR": str(root / "epub-import-cache"),
        "KOMGA_RS_DATA_DIR": str(root / "epub-data"),
    }, root / "epub-import-server.log")
    try:
        health(imported_host, "/api/health", imported)
        for name, book in java_books.items():
            url = f"/api/v1/books/{book['id']}"
            code, headers, body = request(imported_host, url + "/positions")
            assert code == 200 and [headers["Content-Type"], json.loads(body)] == java[name + " full positions"][1], name
            code, headers, body = request(imported_host, url + "/resource/OPS/one.xhtml")
            assert code == 200 and headers["Content-Security-Policy"] == "script-src 'none'; object-src 'none';", (name, code)
            assert body.decode() == java[name + " resource OPS/one.xhtml"][1][-1]
        code, _, body = request(imported_host, f"/api/v1/books/{java_books['Kepub']['id']}/progression")
        assert code == 200 and json.loads(body) == java["Kepub progression read"][1][1]
    finally:
        close(imported)

    with closing(sqlite3.connect(snapshot)) as db, db:
        db.execute("UPDATE media SET extension_value_blob=x'00' WHERE book_id=?",
                   (java_books["Fixed"]["id"],))
    fallback = root / "epub-import-fallback.sqlite"
    subprocess.run([str(opts.binary), "import-komga", "--source", str(snapshot),
                    "--target", str(fallback), "--data-dir", str(root / "epub-fallback-data")],
                   check=True, stdout=subprocess.DEVNULL)
    with closing(sqlite3.connect(fallback)) as db:
        status, = db.execute("SELECT status FROM media WHERE book_id=?",
                             (java_books["Fixed"]["id"],)).fetchone()
        assert status == "OUTDATED", status
        assert db.execute("SELECT count(*) FROM epub_extension").fetchone()[0] == len(java_books) - 1
    print(f"M2b-3 import positions/resources={len(java_books)} progression=1 outdated=1", flush=True)

    # Consume incrementally and sample only the Rust server RSS. The archive
    # contains an unlisted stored member in addition to the compressed resource.
    resource = f"/api/v1/books/{rust_books['Large']['id']}/resource/OPS/large.bin"
    baseline = server_rss(rust_proc.pid)
    samples = [baseline]
    stop = threading.Event()
    def monitor():
        while not stop.wait(0.02):
            samples.append(server_rss(rust_proc.pid))

    sampler = threading.Thread(target=monitor)
    sampler.start()
    try:
        digest, count = hashlib.sha256(), 0
        query = urllib.request.Request(rust_host + resource, headers=basic(ADMIN))
        with opener.open(query, timeout=45) as response:
            assert response.headers["Content-Security-Policy"] == "script-src 'none'; object-src 'none';"
            while chunk := response.read(64 * 1024):
                digest.update(chunk)
                count += len(chunk)
            assert count == int(response.headers["Content-Length"])
        expected = hashlib.sha256()
        for _ in range(192):
            expected.update(b"large synthetic EPUB resource\n" * 32768)
        assert digest.digest() == expected.digest(), digest.hexdigest()
    finally:
        stop.set()
        sampler.join()
    memory = {"resource_bytes": count, "sha256": digest.hexdigest(),
              "archive_bytes": (root / "epub-rust" / "Large" / "Large.epub").stat().st_size,
              "baseline_kib": baseline, "peak_kib": max(samples), "samples": len(samples)}
    assert max(samples) - baseline <= 64 * 1024, memory
    print("M2b-3 resource RSS", json.dumps(memory), flush=True)

    if opts.evidence:
        opts.evidence.mkdir(parents=True, exist_ok=True)
        (opts.evidence / "epub-positions.json").write_text(json.dumps({
            label: {name: data[name + " full positions"][1] for name in java_books}
            for label, data in (("java", java), ("rust", rust))
        }, indent=2, ensure_ascii=False) + "\n")
        (opts.evidence / "epub-rss.json").write_text(json.dumps(memory, indent=2) + "\n")
    return mutation_report(java, rust, "M2b-3", {})


def server_rss(pid):
    return int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)]))


def m2b2_cases(host, official, shelf):
    from concurrent.futures import ThreadPoolExecutor

    evidence = {}
    folder = shelf / "Series"
    generate_pdf(folder, oversized=not official)
    if not official:
        oversized = shelf / "Oversized series"
        oversized.mkdir()
        (folder / "Oversized.pdf").rename(oversized / "Oversized.pdf")
    with zipfile.ZipFile(folder / "Zip.cbz", "w") as archive:
        archive.writestr("01.png", png)
    status, _, body = request(host, "/api/v1/libraries", "POST", {
        "name": "M2b-2 " + shelf.name, "root": str(shelf), "scanPdf": True,
        "hashPages": True, "analyzeDimensions": True,
    })
    assert status == 200, (status, body[:220])
    library = json.loads(body)["id"]
    books = {}

    def ready():
        status, _, raw = request(host, "/api/v1/books/list?unpaged=true", "POST", {
            "condition": {"libraryId": {"operator": "is", "value": library}},
        })
        assert status == 200, raw
        books.update((book["name"], book) for book in json.loads(raw)["content"])
        return len(books) == (4 if official else 5) and all(
            book["media"]["status"] not in ("UNKNOWN", "OUTDATED") for book in books.values()
        )

    assert wait_w6b(ready), ("M2b-2 fixture books did not finish analysis",
                             {name: book["media"] for name, book in books.items()})

    def manifest(headers, body):
        def normalize(value):
            if isinstance(value, dict):
                return {k: normalize(v) for k, v in value.items() if k != "modified"}
            if isinstance(value, list):
                return list(map(normalize, value))
            if isinstance(value, str) and value.startswith(host):
                return value.removeprefix(host).replace(books["Pages"]["id"], "BOOK")
            return value
        return headers.get("Content-Type"), normalize(json.loads(body))

    def run(name, label, suffix, *, accept=None, auth_email=ADMIN, extra=None, project=None):
        headers = basic(auth_email) | (extra or {})
        if accept is not None:
            headers["Accept"] = accept
        url = f"/api/v1/books/{books[name]['id']}{suffix}"
        code, response, raw = request(host, url, headers=headers, timeout=45)
        evidence[name + " " + label] = (code, project(response, raw) if code == 200 and project else None)
        return code, response, raw

    def image(headers, raw):
        return headers.get("Content-Type"), jpeg_dimensions(raw)

    def pdf(headers, raw):
        assert raw.startswith(b"%PDF-"), raw[:20]
        assert pdf_page_count(raw) == 1
        return {
            "type": headers.get("Content-Type"),
            "pageCount": 1,
            "disposition": headers.get("Content-Disposition"),
            "modified": bool(headers.get("Last-Modified")),
            "cache": headers.get("Cache-Control"),
            "csp": headers.get("Content-Security-Policy"),
        }

    for name in ("Pages", "Encrypted", "Damaged"):
        evidence[name + " analysis"] = (200, {
            key: books[name]["media"][key]
            for key in ("status", "mediaType", "pagesCount", "comment")
        })
    for name in ("Encrypted", "Damaged"):
        for route in ("/pages", "/pages/1", "/pages/1/raw", "/manifest", "/manifest/pdf"):
            run(name, route, route)
    run("Zip", "PDF manifest on CBZ", "/manifest/pdf")
    for route in ("/manifest", "/manifest/pdf", "/manifest/divina"):
        run("Pages", route, route, project=manifest)
    run("Pages", "page list", "/pages", project=lambda _, raw: json.loads(raw))
    run("Pages", "first image", "/pages/1", project=image)
    run("Pages", "rotated crop image", "/pages/2", project=image)
    run("Pages", "thumbnail", "/thumbnail", project=image)
    run("Pages", "page thumbnail", "/pages/2/thumbnail", project=image)
    run("Pages", "raw PDF", "/pages/2/raw", project=pdf)
    run("Pages", "invalid raw page", "/pages/4/raw")
    code, headers, _ = run("Pages", "negotiated PDF", "/pages/2", accept="application/pdf", project=pdf)
    if code == 200 and headers.get("ETag"):
        run("Pages", "conditional PDF", "/pages/2", accept="application/pdf",
            extra={"If-None-Match": headers["ETag"]})
    if code == 200 and headers.get("Last-Modified"):
        run("Pages", "unmodified PDF", "/pages/2", accept="application/pdf",
            extra={"If-Modified-Since": headers["Last-Modified"]})
    run("Pages", "specific image preference", "/pages/1",
        accept="image/jpeg,application/pdf", project=image)
    run("Pages", "PDF before image wildcard", "/pages/1",
        accept="image/*,application/pdf", project=pdf)
    run("Pages", "negotiation off", "/pages/1?contentNegotiation=false", accept="application/pdf", project=image)
    run("Pages", "zero-based PDF", "/pages/1?zero_based=true", accept="application/pdf", project=pdf)
    run("Pages", "image quality preference", "/pages/1",
        accept="application/pdf;q=0.5,image/jpeg;q=0.9", project=image)
    run("Pages", "PDF quality preference", "/pages/1",
        accept="image/jpeg;q=0.5,application/pdf;q=0.9", project=pdf)
    run("Pages", "PNG conversion", "/pages/2?contentNegotiation=false&convert=png",
        project=lambda h, raw: (h.get("Content-Type"), raw[:8] == bytes.fromhex("89504e470d0a1a0a"),
                               int.from_bytes(raw[16:20], "big"), int.from_bytes(raw[20:24], "big")))

    restricted = "m2b2-restricted@example.invalid"
    code, _, _ = request(host, f"/api/v1/series/{books['Pages']['seriesId']}/metadata",
                         "PATCH", {"sharingLabels": ["m2b2-block"]})
    assert code == 204
    code, _, _ = request(host, "/api/v2/users", "POST", {
        "email": restricted, "password": PW, "roles": ["PAGE_STREAMING"],
        "sharedLibraries": {"all": False, "libraryIds": [library]}, "labelsExclude": ["m2b2-block"],
    })
    assert code in (200, 201)
    for route in ("/manifest", "/manifest/pdf", "/pages/1/raw"):
        assert run("Pages", f"restricted {route}", route, auth_email=restricted)[0] == 403

    if not official:
        assert request(host, f"/api/v1/books/{books['Pages']['id']}/pages/2/raw",
                       headers=basic(restricted) | {"If-Modified-Since": headers["Last-Modified"]})[0] == 403
        assert run("Oversized", "pixel budget", "/pages/1?contentNegotiation=false")[0] == 413
        del evidence["Oversized pixel budget"]
        link = f"/api/v1/books/{books['Pages']['id']}/pages/"
        with ThreadPoolExecutor(max_workers=6) as executor:
            responses = list(executor.map(
                lambda n: request(host, link + str(n) + "?contentNegotiation=false", timeout=45),
                [1, 2, 3, 1, 2, 3],
            ))
        assert [code for code, _, _ in responses] == [200] * 6
        assert [jpeg_dimensions(raw) for _, _, raw in responses] == [
            [3200, 4000], [3200, 4266], [3200, 3200],
        ] * 2
    return evidence

def wait_w6b(check):
    for _ in range(120):
        if check():
            return True
        time.sleep(0.25)
    return False


def wait_for_w6b_pages(book, count):
    def matches():
        with zipfile.ZipFile(book) as archive:
            return sum(name.endswith(".png") for name in archive.namelist()) == count

    return wait_w6b(matches)


def w6b_image(gray):
    import struct
    import zlib

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    return (png[:8] + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 0, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(bytes((0, gray)))) + chunk(b"IEND", b""))


def w5_cases(host, official, shelf):
    evidence = {}
    reader = basic(LIMITED)

    def call(name, path, expected=None, *, method="GET", data=None, auth=None, project=None):
        status, _, body = request(host, path, method, data, auth)
        if expected is not None and official:
            assert status == expected, (name, status, expected, body[:220])
        projected = project(json.loads(body)) if project and status == (expected or 200) else None
        evidence[name] = (status, projected)
        return json.loads(body) if status == 200 and body else None

    def library_fields(item):
        assert item.pop("id")
        item["scanDirectoryExclusions"].sort()
        return item

    libraries = "/api/v1/libraries"
    fixture = {"name": "W5 shelf", "root": str(shelf)}
    call("library create forbidden", libraries, 403, method="POST", data=fixture, auth=reader)
    call("library blank name", libraries, 400, method="POST", data=fixture | {"name": " "})
    call("library missing root", libraries, 400, method="POST",
         data=fixture | {"root": str(shelf / "missing")})
    call("library root is a file", libraries, 400, method="POST",
         data=fixture | {"root": str(shelf / "Series" / "issue.cbz")})
    library = call("library create and defaults", libraries, 200, method="POST",
                   data=fixture, project=library_fields)
    item = f"{libraries}/{library['id'] if library else 'missing'}"
    library_id = library["id"] if library else "missing"
    book = series = "missing"
    if library:
        for _ in range(80):
            status, _, body = request(host, "/api/v1/books/list?unpaged=true", "POST", {
                "condition": {"libraryId": {"operator": "is", "value": library_id}},
            })
            assert status == 200, body
            books = json.loads(body)["content"]
            if books:
                book, series = books[0]["id"], books[0]["seriesId"]
                break
            time.sleep(0.25)
        assert book != "missing", ("fixture not scanned", library)
    posters = f"/api/v1/series/{series}/thumbnails"
    if library:
        for _ in range(40):
            status, _, body = request(host, posters)
            if status == 200 and json.loads(body):
                break
            time.sleep(0.25)

    def sidecar_fields(rows):
        for row in rows:
            assert row["id"] and row["seriesId"] == series
            row["id"] = "<poster-id>"
            row["seriesId"] = "<series-id>"
        return rows

    rows = call("series sidecar DTO", posters, 200, project=sidecar_fields)
    poster = f"{posters}/{rows[0]['id'] if rows else 'missing'}"
    call("series sidecar select", poster + "/selected", 202, method="PUT")
    call("series sidecar delete refused", poster, 400, method="DELETE")

    for entity, ident, actions in (
        ("books", book, ("analyze", "metadata/refresh")),
        ("series", series, ("analyze", "metadata/refresh")),
        ("libraries", library_id, ("scan?deep=true", "analyze", "metadata/refresh", "empty-trash")),
    ):
        for action in actions:
            path = f"/api/v1/{entity}/{ident}/{action}"
            call(f"{entity} {action} forbidden", path, 403, method="POST", auth=reader)
            call(f"{entity} {action}", path, 202, method="POST")
            call(f"{entity} {action} missing", f"/api/v1/{entity}/missing/{action}",
                 404 if entity == "books" or action in ("scan?deep=true", "empty-trash") else 202,
                 method="POST")

    call("library duplicate name", libraries, 400, method="POST",
         data=fixture | {"root": str(shelf.parent / "W5 sibling")})
    call("library nested root", libraries, 400, method="POST",
         data={"name": "nested", "root": str(shelf / "Series")})
    call("library parent root", libraries, 400, method="POST",
         data={"name": "parent", "root": str(shelf.parent)})
    call("library update forbidden", item, method="PATCH", data=fixture, auth=reader)
    call("library legacy partial update", item, 204, method="PUT",
         data={"name": "W5 updated", "scanInterval": "DISABLED", "importEpubBook": False})
    call("library patch options", item, 204, method="PATCH", data={
        "scanDirectoryExclusions": ["B", "A", "B"], "oneshotsDirectory": "Singles",
        "seriesCover": "LAST", "scanForceModifiedTime": True, "scanOnStartup": True,
    })
    call("library patched fields", item, 200, project=library_fields)
    call("library patch clears nullable fields", item, 204, method="PATCH",
         data={"name": None, "scanDirectoryExclusions": None, "oneshotsDirectory": None})
    call("library cleared fields", item, 200, project=library_fields)
    call("library missing update", libraries + "/missing", 404, method="PUT", data={})
    posters = "/api/v1/books/thumbnails?for_bigger_result_only=true"
    call("bulk thumbnail forbidden", posters, 403, method="PUT", auth=reader)
    call("bulk thumbnail enqueue", posters, 202, method="PUT")
    call("invalid deep flag", f"{libraries}/{library_id}/scan?deep=invalid", 400, method="POST")
    tasks = "/api/v1/tasks"
    call("clear tasks forbidden", tasks, 403, method="DELETE", auth=reader)
    call("clear queued tasks", tasks, 200, method="DELETE",
         project=lambda count: type(count) is int and count >= 0)

    def settings_fields(item):
        if official:
            assert "allowFileWrites" not in item
        else:
            assert type(item.pop("allowFileWrites")) is bool
        port = item["serverPort"]
        assert type(port["effectiveValue"]) is int
        assert port["configurationSource"] in (None, port["effectiveValue"])
        port["configurationSource"] = port["effectiveValue"] = "<listener>"
        context = item["serverContextPath"]
        assert context["configurationSource"] in (None, "")
        assert context["effectiveValue"] in (None, "")
        context["configurationSource"] = context["effectiveValue"] = ""
        return item

    settings = "/api/v1/settings"
    call("public settings", settings, 200, auth=reader, project=lambda item: item)
    call("admin settings", settings, 200, project=settings_fields)
    call("settings update forbidden", settings, 403, method="PATCH", data={}, auth=reader)
    for invalid in ({"serverPort": 65536}, {"rememberMeDurationDays": 0},
                    {"taskPoolSize": -1}, {"serverContextPath": "/bad/"}, {"thumbnailSize": "tiny"}):
        call(f"settings invalid {next(iter(invalid))}", settings, 400, method="PATCH", data=invalid)
    call("settings update", settings, 204, method="PATCH", data={
        "serverPort": 23456, "serverContextPath": "/w5", "rememberMeDurationDays": 12,
        "thumbnailSize": "MEDIUM", "taskPoolSize": 2, "deleteEmptyCollections": True,
        "deleteEmptyReadLists": True, "nextUiAsDefault": True, "koboPort": 23457,
        "kepubifyPath": "/w5/nonexistent-kepubify", "renewRememberMeKey": True,
    })
    call("settings updated values", settings, 200, project=settings_fields)
    call("settings clear values", settings, 204, method="PATCH", data={
        "serverPort": None, "serverContextPath": None, "koboPort": None, "kepubifyPath": None,
    })
    call("settings cleared values", settings, 200, project=settings_fields)

    announcements = "/api/v1/announcements"
    call("announcement forbidden", announcements, 403, method="PUT", data=["w5"], auth=reader)
    call("announcement mark read", announcements, 204, method="PUT", data=["w5", "w5"])
    call("announcement mark read again", announcements, 204, method="PUT", data=["w5", "w5-next"])
    filesystem = "/api/v1/filesystem"
    call("filesystem forbidden", filesystem, 403, method="POST", data={}, auth=reader)
    call("filesystem roots", filesystem, 200, method="POST", data={}, project=lambda item: item)
    call("filesystem unsupported media type", filesystem, 415, method="POST")
    call("filesystem directories", filesystem, 200, method="POST",
         data={"path": str(shelf)}, project=lambda item: item)
    call("filesystem follows directory link", filesystem, 200, method="POST",
         data={"path": str(shelf / "Alias")}, project=lambda item: item)
    call("filesystem relative path", filesystem, 400, method="POST", data={"path": "relative"})
    call("filesystem nonexistent ancestor", filesystem, 400, method="POST",
         data={"path": str(shelf / "missing" / "missing")})
    call("library delete forbidden", item, method="DELETE", auth=reader)
    call("library delete", item, 204, method="DELETE")
    call("library deleted", item, 404)
    call("library delete missing", libraries + "/missing", 404, method="DELETE")
    assert (shelf / "Series" / "issue.cbz").is_file()
    return evidence


def w4_cases(host, context, official):
    evidence = {}
    _, _, b1, b2, _, s1, _, _ = context

    def call(name, path, expected, *, method="GET", data=None, auth=None,
             project=None, upload=None):
        raw = None
        if upload is not None:
            auth = dict(basic(ADMIN) if auth is None else auth)
            auth["Content-Type"] = "multipart/form-data; boundary=komga-w4-fixture"
            raw = (
                b'--komga-w4-fixture\r\nContent-Disposition: form-data; name="file"; '
                b'filename="fixture.png"\r\nContent-Type: image/png\r\n\r\n'
                + upload + b"\r\n--komga-w4-fixture--\r\n"
            )
        status, headers, body = request(host, path, method, data, auth, raw=raw)
        if official:
            assert status == expected, (name, status, expected, body[:220])
        evidence[name] = (status, project(headers, body) if status == expected and project else None)
        return status, body

    reader = basic(LIMITED)
    for kind, owner in (("books", b1), ("series", s1)):
        base = f"/api/v1/{kind}/{owner}"
        posters = base + "/thumbnails"
        legacy = png + b"w4"
        owner_key = "bookId" if kind == "books" else "seriesId"

        def uploaded(item):
            assert item.pop(owner_key) == owner
            item.pop("id")
            return item

        def listed(_, body):
            rows = json.loads(body)
            assert len({row["id"] for row in rows}) == len(rows)
            if kind == "series":
                return [uploaded(row) for row in rows]
            return [uploaded(row) for row in rows if row["type"] == "USER_UPLOADED"]

        def same_bytes(_, body):
            assert body == legacy
            return "uploaded bytes"

        call(f"{kind} initial list", posters, 200, project=listed)
        if kind == "series":
            generated = f"{posters}/generated-{owner}"
            call("series fallback cover", base + "/thumbnail", 200)
            call("series generated ID read", generated, 404)
            call("series generated ID select", generated + "/selected", 404, method="PUT")
            call("series generated ID delete", generated, 404, method="DELETE")
        call(f"{kind} upload forbidden", posters, 403, method="POST", upload=legacy, auth=reader)
        call(f"{kind} upload MIME", posters, 415, method="POST", upload=b"not an image")
        status, body = call(
            f"{kind} upload", posters + "?selected=false", 200,
            method="POST", upload=legacy, project=lambda _, body: uploaded(json.loads(body)),
        )
        call(f"{kind} list after upload", posters, 200, project=listed)
        item = f"{posters}/{json.loads(body)['id'] if status == 200 else 'missing'}"
        call(f"{kind} poster by ID", item, 200, project=same_bytes)
        call(f"{kind} select forbidden", item + "/selected", 403, method="PUT", auth=reader)
        call(f"{kind} select", item + "/selected", 202, method="PUT")
        call(f"{kind} selected cover", base + "/thumbnail", 200, project=same_bytes)
        call(f"{kind} list selected", posters, 200, project=listed)
        call(f"{kind} delete forbidden", item, 403, method="DELETE", auth=reader)
        call(f"{kind} delete", item, 202, method="DELETE")
        call(f"{kind} list after delete", posters, 200, project=listed)

    book = f"/api/v1/books/{b1}"
    series = f"/api/v1/series/{s1}"

    def fields(*keys):
        return lambda _, body: {key: json.loads(body)["metadata"][key] for key in keys}

    call("book metadata forbidden", book + "/metadata", 403, method="PATCH", auth=reader, data={})
    call("book metadata blank title", book + "/metadata", 400, method="PATCH", data={"title": " "})
    call("book metadata update", book + "/metadata", 204, method="PATCH", data={
        "title": "W4 Catalog", "titleLock": True, "numberSort": 2.5, "summary": "W4 summary",
        "releaseDate": "2024-01-02", "authors": [{"name": "W4 Writer", "role": "writer"}],
        "tags": ["W4 Tag"], "tagsLock": True, "isbn": "978-0-306-40615-7",
        "links": [{"label": "Web", "url": "https://example.invalid/w4"}],
        "notableEntities": [{"kind": "character", "name": "W4 Character"}],
    })
    book_fields = fields("title", "titleLock", "numberSort", "summary", "releaseDate",
                         "authors", "tags", "tagsLock", "isbn", "links", "notableEntities")
    call("book metadata fields", book, 200, project=book_fields)
    call("book metadata nulls", book + "/metadata", 204, method="PATCH", data={
        "title": None, "titleLock": None, "summary": None, "releaseDate": None,
        "authors": None, "tags": None, "isbn": None, "links": None, "notableEntities": None,
    })
    call("book metadata cleared fields", book, 200, project=book_fields)
    bulk = "/api/v1/books/metadata"
    call("bulk book metadata decode failure", bulk, 400, method="PATCH",
         data={b1: {"title": "Must not apply"}, b2: {"numberSort": {}}})
    call("bulk book metadata fields after failure", book, 200, project=book_fields)
    call("bulk book metadata runtime failure", bulk, 500, method="PATCH",
         data={b1: {"title": "Commits before error"}, b2: {"links": [{"label": "Missing URL"}]}})
    call("bulk book metadata fields after partial write", book, 200, project=fields("title"))
    call("bulk book metadata skips missing ID", bulk, 204, method="PATCH",
         data={b1: {"title": "Bulk title"}, b2: {"title": "Another bulk title"}, "missing": {"title": "ignored"}})
    call("bulk book first title", book, 200, project=fields("title", "titleLock"))
    call("bulk book second title", f"/api/v1/books/{b2}", 200, project=fields("title"))

    call("series metadata forbidden", series + "/metadata", 403, method="PATCH", auth=reader, data={})
    call("series metadata invalid age", series + "/metadata", 400, method="PATCH", data={"ageRating": -1})
    call("series metadata update", series + "/metadata", 204, method="PATCH", data={
        "title": "W4 Series", "titleSort": "Series, W4", "summary": "Existing summary",
        "language": "en-AU", "readingDirection": "RIGHT_TO_LEFT", "ageRating": 7,
        "genres": ["Mystery"], "genresLock": True, "tags": ["W4"], "totalBookCount": 5, "totalBookCountLock": True,
        "links": [{"label": "Web", "url": "https://example.invalid/w4"}],
        "alternateTitles": [{"label": "Other", "title": "W4 Alternate"}],
    })
    series_fields = fields("title", "titleSort", "summary", "language", "readingDirection",
                           "ageRating", "genres", "genresLock", "tags", "totalBookCount", "totalBookCountLock",
                           "links", "alternateTitles")
    call("series metadata fields", series, 200, project=series_fields)
    call("series metadata nulls", series + "/metadata", 204, method="PATCH", data={
        "summary": None, "readingDirection": None, "ageRating": None, "genres": None,
        "tags": None, "totalBookCount": None, "links": None, "alternateTitles": None,
    })
    call("series metadata cleared fields", series, 200, project=series_fields)

    track = series + "/read-progress"
    call("series mark in progress", book + "/read-progress", 204, method="PATCH", data={"page": 1})
    call("series mark read", track, 204, method="POST")

    def progress(_, body):
        record = json.loads(body)["readProgress"]
        return None if record is None else {key: record[key] for key in ("page", "completed")}

    call("series completed book one", book, 200, project=progress)
    call("series completed book two", f"/api/v1/books/{b2}", 200, project=progress)
    call("series mark unread", track, 204, method="DELETE")
    call("series cleared book one", book, 200, project=progress)
    call("series cleared book two", f"/api/v1/books/{b2}", 200, project=progress)
    return evidence


def w2_cases(host, context, official):
    evidence = {}
    call = w2_call(host, evidence, official)
    users = "/api/v2/users"
    admin, reader = basic(ADMIN), basic(LIMITED)
    _, me = call("admin identity DTO", users + "/me", 200, auth=admin, project=w2_user)
    _, other = call("reader identity DTO", users + "/me", 200, auth=reader, project=w2_user)
    admin_id, reader_id = me["id"], other["id"]
    call("list DTOs", users, 200, project=lambda items: sorted(
        map(w2_user, items), key=lambda item: item["email"]))
    call("list denied for reader", users, 403, auth=reader)
    call("list requires credentials", users, 401, auth={})
    call("create denied for reader", users, 403, method="POST",
         data={"email": "w2-denied@example.invalid", "password": PW}, auth=reader)
    call("create invalid email", users, 400, method="POST",
         data={"email": "invalid", "password": PW})
    call("create duplicate case-insensitive email", users, 400, method="POST",
         data={"email": ADMIN.upper(), "password": PW})
    for method, data in (("PATCH", {}), ("DELETE", None)):
        call(f"{method} admin self", f"{users}/{admin_id}", 403, method=method, data=data)
        call(f"{method} missing user", users + "/missing", 404, method=method, data=data)
        call(f"{method} denied for reader", f"{users}/{reader_id}", 403,
             method=method, data=data, auth=reader)
    call("change another password denied", f"{users}/{admin_id}/password", 403,
         method="PATCH", data={"password": PW}, auth=reader)
    call("change missing password target", f"{users}/missing/password", 404,
         method="PATCH", data={"password": PW})
    call("blank password", users + "/me/password", 400, method="PATCH",
         data={"password": " "}, auth=reader)
    call("latest unknown user", users + "/missing/authentication-activity/latest", 404)
    call("latest other user denied", f"{users}/{admin_id}/authentication-activity/latest",
         403, auth=reader)
    call("all activity denied", users + "/authentication-activity", 403, auth=reader)

    call("invalid W2 regex title sort", "/api/v1/series?search_regex=%5B,TITLE_SORT", 500)

    settings = "/api/v1/client-settings"
    native_preference = "showHiddenInCompatibleClients"
    for scope, auth in (("global", admin), ("user", reader)):
        path = f"{settings}/{scope}"
        values = {"w2.keep": {"value": "keep"}, "w2.remove": {"value": "gone"}}
        if scope == "global":
            for value in values.values():
                value["allowUnauthorized"] = False
            values["w2.keep"]["allowUnauthorized"] = True
            call("global PATCH denied", path, 403, method="PATCH", data=values, auth=reader)
            call("global DELETE denied", path, 403, method="DELETE", data=["w2.keep"], auth=reader)
        call(f"{scope} settings write", path, 204, method="PATCH", data=values, auth=auth)
        call(f"{scope} setting invalid namespace", path, 400, method="PATCH",
             data={"Invalid": values["w2.keep"]}, auth=auth)
        updated = {"value": "updated"}
        if scope == "global":
            updated["allowUnauthorized"] = False
        call(f"{scope} update existing setting", path, 204, method="PATCH",
             data={"w2.keep": updated}, auth=auth)
        call(f"{scope} invalid blank value", path, 400, method="PATCH",
             data={"w2.keep": updated | {"value": " "}}, auth=auth)
        call(f"{scope} invalid key for deletion", path, 400, method="DELETE",
             data=["invalid!"], auth=auth)
        call(f"{scope} settings delete", path, 204, method="DELETE",
             data=["w2.remove", "w2.missing"], auth=auth)
        call(f"{scope} settings round-trip", path + "/list", 200, auth=auth,
             project=lambda entries: {k: v for k, v in entries.items() if k != native_preference})
        if scope == "global":
            call("global public settings", path + "/list", 200, auth={}, project=dict)
        else:
            call("user setting isolation", path + "/list", 200, auth=admin, project=dict)

    if official:
        evidence["client settings keep M5 preference"] = (None, True)
    else:
        call("client settings keep M5 preference", "/api/rr/v1/preferences", 200,
             auth=reader, project=lambda preferences: preferences.get(native_preference))

    email, new_password = "w2-created@example.invalid", secrets.token_urlsafe(24)
    _, created = call("create user DTO", users, 201, method="POST", data={
        "email": email, "password": PW, "roles": ["PAGE_STREAMING", "USER", "unknown"],
        "sharedLibraries": {"all": False, "libraryIds": [context[0], "missing"]},
        "ageRestriction": {"age": 17, "restriction": "ALLOW_ONLY"},
        "labelsAllow": [" Comics ", "COMICS"], "labelsExclude": ["mature"],
    }, project=lambda payload: w2_user(payload, generated=True))
    if created is None:
        return evidence
    uid = created["id"]
    route, self_route = f"{users}/{uid}", users + "/me"
    activity = "/authentication-activity"
    user_agent = {"User-Agent": "komga-w2-activity-check"}
    def password_auth(password):
        return user_agent | {
            "Authorization": "Basic " + base64.b64encode(f"{email}:{password}".encode()).decode()
        }
    def cookie(headers):
        return {"Cookie": headers["Set-Cookie"].split(";", 1)[0]}

    headers, _ = call("initial password login", self_route, 200, auth=password_auth(PW))
    session = cookie(headers)
    call("invalid age restriction", route, 400, method="PATCH",
         data={"ageRestriction": {"age": -1, "restriction": "EXCLUDE"}})
    call("update account fields", route, 204, method="PATCH", data={
        "roles": ["FILE_DOWNLOAD"], "sharedLibraries": {"all": True, "libraryIds": []},
        "ageRestriction": None, "labelsAllow": None, "labelsExclude": [],
    })
    call("old session after account update", self_route, 401, auth=session)
    headers, _ = call("updated identity DTO", self_route, 200, auth=password_auth(PW),
                      project=lambda payload: w2_user(payload, generated=True))
    session = cookie(headers)
    call("admin changes reader password", route + "/password", 204, method="PATCH",
         data={"password": new_password})
    call("old session after admin password reset", self_route, 401, auth=session)
    call("old Basic password rejected", self_route, 401, auth=password_auth(PW))
    headers, _ = call("new Basic password accepted", self_route, 200,
                      auth=password_auth(new_password))
    if not headers:
        return evidence

    keys = self_route + "/api-keys"
    auth = cookie(headers)
    call("empty API key list", keys, 200, auth=auth, project=list)
    call("blank API key comment", keys, 400, method="POST", auth=auth, data={"comment": " "})
    _, key = call("create API key", keys, 200, method="POST", auth=auth,
                  data={"comment": " compatibility key "},
                  project=lambda payload: w2_key(payload, created=True))
    if key is None:
        return evidence
    call("duplicate API key comment", keys, 400, method="POST", auth=auth,
         data={"comment": "COMPATIBILITY KEY"})
    call("redacted API key list", keys, 200, auth=auth,
         project=lambda items: list(map(w2_key, items)))
    key_auth = user_agent | {"X-Api-Key": key["key"]}
    call("created API key authenticates", self_route, 200, auth=key_auth,
         project=lambda payload: w2_user(payload, generated=True))
    latest = route + activity + "/latest"
    query = "?apikey_id=" + key["id"]
    call("latest by API key for admin", latest + query, 200, project=w2_event)
    call("latest by API key for owner", latest + query, 200, auth=auth, project=w2_event)
    call("latest missing key activity", latest + "?apikey_id=missing", 404, auth=auth)
    call("API key owned by another user", keys + "/" + key["id"], 404, method="DELETE")
    call("delete owned API key", keys + "/" + key["id"], 204, method="DELETE", auth=auth)
    call("revoked API key denied", self_route, 401, auth=key_auth)
    call("repeated API key deletion", keys + "/" + key["id"], 404, method="DELETE", auth=auth)

    def api_key_failures(page):
        failures = [w2_event(event) for event in page["content"]
                    if event["source"] == "ApiKey" and not event["success"]
                    and event["userAgent"] == user_agent["User-Agent"]]
        assert len(failures) == 1
        fingerprint = failures[0]["apiKeyComment"]
        assert len(fingerprint) == 32 and fingerprint != key["key"], "expected masked API key"
        failures[0]["apiKeyComment"] = "<fingerprint>"
        return failures

    call("rejected API key authentication activity", users + activity + "?unpaged=true",
         200, project=api_key_failures)

    def my_page(page):
        page = dict(page)
        page["content"] = sorted(
            (w2_event(e) for e in page["content"]
             if e["userAgent"] == user_agent["User-Agent"]),
            key=lambda event: (event["source"], event["success"]),
        )
        # Password-auth caches differ. Check the full success/failure event shape
        # and de-duplicate repeated successful passwords.
        unique = {json.dumps(event, sort_keys=True) for event in page["content"]}
        page["content"] = [json.loads(event) for event in sorted(unique)]
        page["totalElements"] = page["numberOfElements"] = "<runtime count>"
        return page

    call("own authentication page", self_route + activity + "?unpaged=true", 200,
         auth=auth, project=my_page)
    call("global authentication page", users + activity + "?size=2&sort=dateTime,desc", 200,
         project=lambda page: {k: (len(v) if k == "content" else
             "<runtime count>" if k in ("totalElements", "totalPages") else v)
             for k, v in page.items()})
    call("self password via ID", route + "/password", 204, method="PATCH", auth=auth,
         data={"password": PW})
    call("self password by ID expires cookie", self_route, 401, auth=auth)
    headers, _ = call("password by ID took effect", self_route, 200, auth=password_auth(PW))
    if headers:
        session = cookie(headers)
        call("self password via me", self_route + "/password", 204, method="PATCH",
             auth=session, data={"password": new_password})
        call("self password via me expires cookie", self_route, 401, auth=session)
    call("old password after self-change", self_route, 401, auth=password_auth(PW))
    call("delete account", route, 204, method="DELETE")
    call("deleted account cannot authenticate", self_route, 401, auth=password_auth(new_password))
    return evidence


def seed_w1_catalog(context, series_fixture):
    _, _, b1, b2, b3, _, _, _ = context
    s2, _, _ = series_fixture
    with closing(sqlite3.connect(old_dir / "database.sqlite")) as db, db:
        db.execute("INSERT INTO book_metadata_author(book_id,name,role) VALUES (?, 'Private Author', 'inker')", (b3,))
        db.executemany(
            "INSERT INTO book_metadata_notable_entities(book_id,kind,name) VALUES (?,?,?)",
            [(b1, "character", "Élan"), (b2, "place", "Public City"), (b3, "team", "Private Team")],
        )
        db.executemany(
            "INSERT INTO historical_event(id,type,book_id,series_id,timestamp) VALUES (?,?,?,?,?)",
            [("w1-import", "BookImported", b1, None, "2024-04-01 12:00:00"),
             ("w1-delete", "SeriesDirectoryDeleted", None, s2, "2024-04-02 13:04:05")],
        )
        db.execute("INSERT INTO historical_event_properties(id,key,value) VALUES ('w1-import','source','fixture')")


def seed_w1_filters(context, series_fixture):
    _, _, b1, b2, _, s1, _, _ = context
    s2, _, _ = series_fixture
    for upstream, database in [(True, old_dir / "database.sqlite"), (False, root / "new.sqlite")]:
        genres = "series_metadata_genre" if upstream else "series_genre"
        series_tags = "series_metadata_tag" if upstream else "series_tag"
        authors = "book_metadata_author" if upstream else "book_author"
        aggregate = "book_metadata_aggregation" if upstream else "series_book_metadata_aggregation"
        deleted = "deleted_date" if upstream else "deleted_at"
        with closing(sqlite3.connect(database)) as db, db:
            # Restore membership after book-list trash cases edited rows directly.
            db.execute(f"UPDATE book SET file_hash='',{deleted}=NULL")
            db.execute(
                "UPDATE book SET file_hash='w1-fixture-hash',file_size=900 WHERE id IN (?,?)",
                (b1, b2),
            )
            db.execute(
                "UPDATE book_metadata SET release_date='2020-12-31' WHERE book_id=?",
                (b1,),
            )
            db.execute("UPDATE series_metadata SET publisher='Private Press',language='ja' WHERE series_id=?", (s2,))
            db.execute(f"INSERT INTO {series_tags}(series_id,tag) VALUES (?, 'private tag')", (s2,))
            db.execute(f"DELETE FROM {genres} WHERE series_id=?", (s2,))
            db.execute(f"INSERT INTO {genres}(series_id,genre) VALUES (?, 'Mystery')", (s2,))
            db.execute(
                f"UPDATE {authors} SET name=replace(name,'Jane','June')||' Jr.' WHERE book_id=?",
                (b2,),
            )
            db.execute(f"UPDATE {aggregate} SET release_date='2023-10-01' WHERE series_id=?", (s2,))
            tags = ["Fábula", "Longform", "mystery,crime"]
            if upstream:
                db.execute("DELETE FROM book_metadata_aggregation_tag WHERE series_id=?", (s1,))
                db.executemany(
                    "INSERT INTO book_metadata_aggregation_tag(series_id,tag) VALUES (?,?)",
                    [(s1, tag) for tag in tags],
                )
            else:
                db.execute(
                    "UPDATE series_book_metadata_aggregation SET tags_json=? WHERE series_id=?",
                    (json.dumps(tags), s1),
                )


def check_w1_local(context):
    _, _, b1, _, _, s1, _, _ = context
    shared = basic(LIMITED)
    for host in (java_host, rust_host):
        status, headers, _ = request(host, "/api/v1/login/set-cookie", headers=shared)
        assert status == 204, ("set-cookie", status)
        cookie = next(
            value.split(";", 1)[0]
            for value in headers.get_all("Set-Cookie", [])
            if value.startswith("KOMGA-SESSION=")
        )
        session = {"Cookie": cookie}
        assert request(host, "/api/v1/libraries", headers=session)[0] == 200
        status, headers, _ = request(host, "/api/logout", headers=session)
        assert status == 204
        assert any(
            value.startswith("KOMGA-SESSION=;") and "max-age=0" in value.lower()
            for value in headers.get_all("Set-Cookie", [])
        )
        assert request(host, "/api/v1/libraries", headers=session)[0] == 401
    print("PASS W1 GET logout expires both sessions", flush=True)

    tied = []
    for upstream, host, database in (
        (True, java_host, old_dir / "database.sqlite"),
        (False, rust_host, root / "new.sqlite"),
    ):
        authors = "book_metadata_author" if upstream else "book_author"
        with closing(sqlite3.connect(database)) as db, db:
            db.execute(
                f"INSERT INTO {authors}(book_id,name,role) VALUES (?, 'Dœ, Jane', 'editor')",
                (b1,),
            )
        status, _, body = request(host, "/api/v2/authors?search=jane&unpaged=true", headers=shared)
        assert status == 200
        tied.append(sorted(json.loads(body)["content"], key=lambda row: row["role"]))
    assert tied[0] == tied[1] == [
        {"name": "Dœ, Jane", "role": "editor"},
        {"name": "Dœ, Jane", "role": "writer"},
    ]
    print("PASS W1 author roles for the same name", flush=True)

    def patch(path, data):
        status, _, _ = request(rust_host, path, "PATCH", data, shared)
        assert status == 200, (path, status)

    def content(path, expected, auth=shared):
        status, _, body = request(rust_host, path, headers=auth)
        assert status == 200, (path, status)
        page = json.loads(body)
        assert page["content"] == expected, (path, page["content"], expected)
        assert page["totalElements"] == len(expected), (path, page["totalElements"])

    tags = "/api/v2/tags?search=fabula"
    patch(f"/api/rr/v1/books/{b1}/state", {"hidden": True})
    content(tags, [])
    content(tags + "&include=BOOK", [])
    content(tags, ["Fábula"], basic(ADMIN))
    content("/api/v2/authors/names?search=jane&role=writer", [])
    content("/api/v3/notable-entities/names?search=elan", [])
    content("/api/v2/series/release-years", ["2024"])
    patch(f"/api/rr/v1/series/{s1}/state", {"hidden": True})
    content("/api/v2/genres", [])
    content("/api/v1/series", [])
    content(tags, [])
    patch("/api/rr/v1/preferences", {"showHiddenInCompatibleClients": True})
    content(tags, ["Fábula"])
    content("/api/v2/series/release-years", ["2020"])
    content("/api/v2/publishers?search=Private", [])
    print("PASS W1 hidden books and series scope, totals and preference", flush=True)


def seed_deck_candidates(book_id):
    def copy_row(db, table, key, new_id, **changes):
        source = db.execute(
            f"SELECT * FROM {table} WHERE {key}=?", (book_id,)
        ).fetchone()
        row = {column.lower(): value for column, value in dict(source).items()}
        row.update({key: new_id, **changes})
        columns = ",".join(row.keys())
        placeholders = ",".join("?" for _ in row)
        db.execute(
            f"INSERT INTO {table} ({columns}) VALUES ({placeholders})",
            tuple(row.values()),
        )

    # Prior cases require the original three books. This last phase adds two
    # same-volume candidates to Shelf B in the two disposable databases.
    candidates = ("fixture-deck-a", "fixture-deck-b")
    for newer, database in enumerate(
        (old_dir / "database.sqlite", root / "new.sqlite")
    ):
        path_column = "path" if newer else "url"
        with closing(sqlite3.connect(database)) as db, db:
            db.row_factory = sqlite3.Row
            for index, candidate in enumerate(candidates, start=4):
                name = f"Issue {index}"
                path = root / "Shelf B" / "Second Series" / f"{name}.cbz"
                copy_row(
                    db,
                    "book",
                    "id",
                    candidate,
                    name=name,
                    number=9 - index,
                    **{path_column: str(path) if newer else path.as_uri()},
                )
                copy_row(
                    db,
                    "book_metadata",
                    "book_id",
                    candidate,
                    title=name,
                    number=str(index),
                    number_sort=4,
                )
                copy_row(db, "media", "book_id", candidate)
            db.execute(
                "UPDATE series SET book_count=3 WHERE id=(SELECT series_id FROM book WHERE id=?)",
                (book_id,),
            )
    return candidates


def deck_progress(book, payload, user=ADMIN):
    method = "DELETE" if payload is None else "PATCH"
    for host in (java_host, rust_host):
        status, _, body = request(
            host, f"/api/v1/books/{book}/read-progress", method, payload, basic(user)
        )
        assert status == 204, (method, book, status, body)


def set_progress_dates(books):
    # The two real HTTP writes can cross a wall-clock second. Fixture dates
    # make subsequent full DTO comparisons and recency order deterministic.
    for upstream, database in [
        (True, old_dir / "database.sqlite"),
        (False, root / "new.sqlite"),
    ]:
        columns = (
            "read_date=?,created_date=?,last_modified_date=?"
            if upstream
            else "read_at=?,created_at=?,updated_at=?"
        )
        suffix = " 00:00:00" if upstream else "T00:00:00Z"
        with closing(sqlite3.connect(database)) as db, db:
            for month, book in enumerate(books, start=1):
                date = f"2024-{month:02d}-01{suffix}"
                db.execute(
                    f"UPDATE read_progress SET {columns} WHERE book_id=?",
                    (date, date, date, book),
                )
                if upstream:
                    db.execute(
                        "UPDATE read_progress_series SET most_recent_read_date=? "
                        "WHERE series_id=(SELECT series_id FROM book WHERE id=?)",
                        (date, book),
                    )


def deck_cases(add, context, first_candidate):
    liba, libb, _, b2, _, _, _, _ = context
    path = "/api/v1/books/ondeck"
    add(path, ids=[first_candidate, b2])
    add(path + "?size=1", ids=[first_candidate])
    add(path + "?size=1&page=1", ids=[b2])
    add(path + "?size=1&page=2", ids=[])
    add(
        path + "?sort=metadata.numberSort,asc&sort=name,desc&unpaged=bad",
        ids=[first_candidate, b2],
    )
    add(path + "?size=1&unpaged=true", ids=[first_candidate])
    add(path + f"?library_id={liba}", ids=[b2])
    add(path + f"?library_id={libb}", ids=[first_candidate])
    add(path + f"?library_id={liba},{libb}", ids=[first_candidate, b2])
    add(path + f"?library_id={liba}&library_id={libb}", ids=[first_candidate, b2])
    add(path + "?library_id=", ids=[])
    add(path + "?library_id=no-such-library", ids=[])
    add(path, auth=basic(LIMITED), ids=[b2])
    add(path + "?size=1&page=1", auth=basic(LIMITED), ids=[])
    add(path + f"?library_id={libb}", auth=basic(LIMITED), ids=[])
    add(path + f"?library_id={liba}&library_id={libb}", auth=basic(LIMITED), ids=[b2])
    add(path, auth=basic(AGE_LIMITED), ids=[first_candidate])
    add(path, auth={}, mode="error", expected_status=401)
    add("/opds/v1.2/ondeck?size=1", mode="feed", require_entries=True)
    add(f"/api/v1/books/{first_candidate}/readlists", ids=[])


def check_deck_and_references(add, cases, context, series_fixture, navigation_fixture):
    _, _, b1, b2, b3, s1, _, _ = context
    report = []
    set_reference_deleted(context, False)
    cases.clear()
    reference_cases(add, context, series_fixture, navigation_fixture)
    report.extend(check_cases(cases))
    set_reference_deleted(context, True)
    cases.clear()
    add(f"/api/v1/series/{s1}/collections", auth=basic(LIMITED))
    add(f"/api/v1/books/{b3}/readlists", auth=basic(AGE_LIMITED))
    report.extend(check_cases(cases))
    set_reference_deleted(context, False)

    cases.clear()
    add("/api/v1/books/ondeck", ids=[b2])
    add("/api/v1/books/ondeck", auth=basic(LIMITED), ids=[])
    report.extend(check_cases(cases))

    candidate, later_candidate = seed_deck_candidates(b3)
    # Read dates establish B before A regardless of fixture or request timing.
    for book in (b1, b3):
        deck_progress(book, {"completed": True})
    deck_progress(b1, {"completed": True}, LIMITED)
    deck_progress(b3, {"completed": True}, AGE_LIMITED)
    set_progress_dates((b1, b3))
    cases.clear()
    deck_cases(add, context, candidate)
    report.extend(check_cases(cases))

    deck_progress(later_candidate, {"page": 1})
    cases.clear()
    add("/api/v1/books/ondeck", ids=[b2])
    add("/opds/v1.2/ondeck", mode="feed", require_entries=True)
    add("/api/v1/books/ondeck", auth=basic(AGE_LIMITED), ids=[candidate])
    report.extend(check_cases(cases))
    deck_progress(later_candidate, None)

    for database, column in [
        (old_dir / "database.sqlite", "deleted_date"),
        (root / "new.sqlite", "deleted_at"),
    ]:
        with closing(sqlite3.connect(database)) as db, db:
            db.execute(
                f"UPDATE book SET {column}='2024-04-01 00:00:00' WHERE id=?",
                (candidate,),
            )
            db.execute("UPDATE media SET status='ERROR' WHERE book_id=?", (candidate,))
    cases.clear()
    add("/api/v1/books/ondeck", ids=[candidate, b2])
    add("/opds/v1.2/ondeck", mode="feed", require_entries=True)
    report.extend(check_cases(cases))
    return report


def setup_member_filters(context):
    _, _, b1, b2, b3, _, _, _ = context
    # Give the same series three distinct account-local states across the
    # fixture: the admin has read b1 and started b2, the shared user has
    # read b1 and never opened b2. b3 belongs to the other library.
    deck_progress(b2, {"page": 1})
    set_progress_dates((b1, b2, b3))
    for upstream, database in [
        (True, old_dir / "database.sqlite"),
        (False, root / "new.sqlite"),
    ]:
        deleted = "deleted_date" if upstream else "deleted_at"
        path_column = "url" if upstream else "path"
        tags = "book_metadata_tag" if upstream else "book_tag"
        authors = "book_metadata_author" if upstream else "book_author"
        with closing(sqlite3.connect(database)) as db, db:
            db.execute("UPDATE book SET file_size=900 WHERE id IN (?,?)", (b1, b2))
            for book, filename in [
                (b1, "Élan [1] Issue 1.cbz"),
                (b2, "Alpha Issue 2.cbz"),
            ]:
                path = root / "Shelf A" / "First Series" / filename
                db.execute(
                    f"UPDATE book SET {path_column}=? WHERE id=?",
                    (path.as_uri() if upstream else str(path), book),
                )
            db.execute(
                f"UPDATE book SET {deleted}='2024-04-01 00:00:00' WHERE id IN (?,?)",
                (b2, b3),
            )
            db.execute("UPDATE media SET status='OUTDATED' WHERE book_id=?", (b2,))
            db.executemany(
                "UPDATE book_metadata SET title=?,number_sort=?,release_date=? WHERE book_id=?",
                [("Élan", 2, "2024-03-01", b1), ("Zulu", 1, "2024-01-01", b2)],
            )
            db.execute(
                "UPDATE book_metadata SET release_date='2024-02-01' WHERE book_id=?",
                (b3,),
            )
            for book, labels, roles in [
                (b1, ["Fábula", "mystery,crime"], ["writer", "penciller"]),
                (b2, ["Longform"], ["penciller", "writer"]),
            ]:
                db.execute(f"DELETE FROM {tags} WHERE book_id=?", (book,))
                db.execute(f"DELETE FROM {authors} WHERE book_id=?", (book,))
                db.executemany(
                    f"INSERT INTO {tags}(book_id,tag) VALUES (?,?)",
                    [(book, label) for label in labels],
                )
                db.executemany(
                    f"INSERT INTO {authors}(book_id,name,role) VALUES (?,?,?)",
                    [(book, "Dœ, Jane", roles[0]), (book, "Helper", roles[1])],
                )


def book_member_cases(add, context, series_fixture, navigation_fixture, second_only):
    liba, libb, b1, b2, b3, s1, _, _ = context
    ordered, unordered = navigation_fixture
    limited, age_limited = basic(LIMITED), basic(AGE_LIMITED)
    series = f"/api/v1/series/{s1}/books"
    readlist = f"/api/v1/readlists/{ordered}/books"
    release = f"/api/v1/readlists/{unordered}/books"
    second = f"/api/v1/readlists/{second_only}/books"
    series_books, ordered_books = [b2, b1], [b2, b1, b3]
    writer = urllib.parse.quote("doe, jane,WRITER")
    penciller = urllib.parse.quote("Dœ, Jane,penciller")
    for path, all_books in [(series, series_books), (readlist, ordered_books)]:
        for query, ids in [
            ("", all_books),
            ("?size=1&page=0", [b2]),
            ("?size=1&page=1", [b1]),
            ("?size=1&page=8", []),
            ("?size=1&page=8&unpaged=on", all_books),
            ("?page=-1&size=0", all_books),
            ("?page=invalid&size=invalid", all_books),
            ("?size=9000", all_books),
            ("?deleted=false&deleted=true", [b1]),
            ("?deleted=", all_books),
            ("?deleted=yes", [book for book in all_books if book != b1]),
            ("?media_status=OUTDATED", [b2]),
            ("?media_status=OUTDATED,READY", all_books),
            ("?media_status=OUTDATED&media_status=READY", all_books),
            ("?media_status=", all_books),
            ("?read_status=IN_PROGRESS", [b2]),
            ("?read_status=UNREAD", []),
            ("?read_status=READ", [book for book in all_books if book != b2]),
            ("?read_status=READ&read_status=IN_PROGRESS", all_books),
            ("?tag=fabula", [b1]),
            ("?tag=fabula,Longform", [b2, b1]),
            ("?tag=mystery%2Ccrime", []),
            ("?tag=mystery%2Ccrime&tag=unknown", [b1]),
            ("?tag=", all_books),
            (f"?author={writer}", [b1]),
            (f"?author={writer}&author={penciller}", [b2, b1]),
            ("?author=missing-role", all_books),
            (f"?author={writer}&tag=Longform", []),
            (
                f"?author={writer}&media_status=READY&read_status=READ&deleted=false",
                [b1],
            ),
        ]:
            add(path + query, ids=ids)
        add(path + "?size=1&read_status=UNREAD", auth=limited, ids=[b2])
        add(path + "?size=1&page=1&read_status=UNREAD", auth=limited, ids=[])
        add(path, auth={}, mode="error", expected_status=401)
        for query in [
            "media_status=ready",
            "media_status=READY,bad",
            "media_status=READY,&read_status=finished",
            "read_status=finished",
            "deleted=wrong",
            "unpaged=",
        ]:
            add(path + "?" + query, mode="error", expected_status=400)
        for query in ["media_status=READY,", "read_status=READ,"]:
            add(path + "?" + query, mode="error", expected_status=500)

    for query, ids in [
        ("?sort=,desc", series_books),
        ("?sort=metadata.title,asc", [b1, b2]),
        ("?sort=metadata.title,desc,ignorecase", [b2, b1]),
        ("?sort=fileSize,desc&sort=name,asc", [b1, b2]),
        ("?sort=fileSize,metadata.title,asc", [b1, b2]),
        ("?sort=unknown&sort=fileSize,desc&sort=name,asc", [b1, b2]),
        ("?sort=unknown&tag=fabula", [b1]),
        ("?sort=readProgress.readDate,desc", [b2, b1]),
        ("?sort=url,asc", [b1, b2]),
        ("?sort=url,desc", [b2, b1]),
        (f"?library_id={libb}&search=absent&publisher=absent", series_books),
    ]:
        add(series + query, ids=ids)
    for query, ids in [
        ("?sort=name,asc&sort=fileSize,desc", ordered_books),
        (f"?library_id={liba}", [b2, b1]),
        (f"?library_id={libb}", [b3]),
        (f"?library_id={liba},{libb}", ordered_books),
        (f"?library_id={liba}&library_id={libb}", ordered_books),
        (f"?library_id={liba},{libb}&library_id={libb}", [b3]),
        ("?library_id=", ordered_books),
        ("?search=absent&publisher=absent", ordered_books),
    ]:
        add(readlist + query, ids=ids)
    add(readlist + f"?library_id={libb}", auth=limited, ids=[])
    add(
        readlist + f"?library_id={liba}&read_status=UNREAD&size=1",
        auth=limited,
        ids=[b2],
    )
    add(release + "?size=2&sort=name,desc", ids=[b2, b3])
    add(release + "?size=1&page=2&sort=name,desc", ids=[b1])
    add(second + "?deleted=true", auth=age_limited, ids=[b3])
    add(second + "?deleted=false", auth=age_limited, ids=[])
    add(second, auth=limited, mode="error", expected_status=404)
    add(series, auth=age_limited, mode="error", expected_status=403)
    add(
        f"/api/v1/series/{series_fixture[0]}/books",
        auth=limited,
        mode="error",
        expected_status=403,
    )

    missing_series = "/api/v1/series/no-such-series/books"
    missing_list = "/api/v1/readlists/no-such-readlist/books"
    add(missing_series, ids=[])
    add(missing_series, auth=limited, mode="error", expected_status=404)
    add(missing_series, auth=age_limited, mode="error", expected_status=500)
    add(missing_list, mode="error", expected_status=404)
    for path in [missing_series, missing_list]:
        add(path + "?media_status=bad", mode="error", expected_status=400)
        add(
            path + "?read_status=READ,", auth=limited, mode="error", expected_status=404
        )


def search_syntax_cases(add, context, series_fixture):
    _, _, b1, b2, b3, s1, _, _ = context
    s2 = series_fixture[0]
    series_path = "/api/v1/series/list?sort=metadata.titleSort,asc"
    for term, ids in (
        ('"First Series"', [s1]),
        ("First AND Second", []),
        ("First OR nonexistent", [s1, s2]),
        ("(First OR nonexistent) AND Series", [s1]),
        ("NOT First", [s2]),
        ("+First -Second", [s1]),
        ("title:First", [s1]),
        ('publisher:"Fixture Publisher"', [s1, s2]),
        ('author:"Fixture Author"', [s1, s2]),
        ("First*", [s1]),
        ("Fir?t", [s1]),
        ("*irst", []),
        ("*:*", [s1, s2]),
        ('"First', []),
        ("unknown:First", []),
    ):
        add(series_path, "POST", {"fullTextSearch": term}, ids=ids)
    for term, ids in (
        ('"Issue 2"', [b2]),
        ("Issue NOT 2", [b1, b3]),
        ("isbn:9780306406157", [b2]),
        ('tag:"fixture tag"', [b1, b2, b3]),
        ("status:ready", [b1, b2, b3]),
    ):
        add(
            "/api/v1/books/list?sort=metadata.title,asc",
            "POST",
            {"fullTextSearch": term},
            ids=ids,
        )


def legacy_web_cases(add, context, series_fixture):
    liba, libb, _, _, _, s1, _, coll = context
    s2, _, _ = series_fixture
    reader = basic(LIMITED)
    library = {"libraryId": {"operator": "is", "value": liba}}
    empty_filters = [{"anyOf": []}, {"allOf": [{"anyOf": []}]}]
    series_query = {"condition": {"allOf": [library, *empty_filters]}}
    groups = "/api/v1/series/list/alphabetical-groups"
    for payload, auth in (
        ({}, None),
        ({}, reader),
        ({}, basic(AGE_LIMITED)),
        (series_query, reader),
        ({"condition": {"libraryId": {"operator": "is", "value": libb}}}, reader),
        ({"condition": {"deleted": {"operator": "isFalse"}}}, None),
        ({"condition": {"seriesStatus": {"operator": "is", "value": "ENDED"}}}, None),
        ({"fullTextSearch": "漫画别名"}, reader),
        ({"fullTextSearch": "definitelynotinfixture"}, reader),
    ):
        add(groups, "POST", payload, auth=auth)
    add(groups, "POST", {}, auth={}, mode="error", expected_status=401)
    add(groups, "POST", None, auth=reader, mode="error", expected_status=415)
    add(
        groups,
        "POST",
        {"condition": {"unknown": {}}},
        mode="error",
        expected_status=400,
    )

    series_list = "/api/v1/series/list?sort=metadata.titleSort,asc"
    add(series_list, "POST", series_query, auth=reader, ids=[s1])
    for operator, ids in (("beginsWith", [s1]), ("doesNotBeginWith", [s2])):
        add(
            series_list,
            "POST",
            {
                "condition": {
                    "anyOf": [
                        *empty_filters,
                        {"titleSort": {"operator": operator, "value": "f"}},
                    ]
                }
            },
            ids=ids,
        )
    add(
        "/api/v1/books/list?sort=metadata.numberSort,asc",
        "POST",
        {
            "condition": {
                "allOf": [
                    {"seriesId": {"operator": "is", "value": s1}},
                    *empty_filters,
                ]
            }
        },
        auth=reader,
        ids=list(context[2:4]),
    )
    add(
        "/api/v1/books/list?sort=readProgress.readDate,desc",
        "POST",
        {
            "condition": {
                "allOf": [
                    library,
                    {"readStatus": {"operator": "is", "value": "IN_PROGRESS"}},
                ]
            }
        },
        ids=[],
    )
    add(
        "/api/v1/books/list?sort=metadata.releaseDate,desc",
        "POST",
        {
            "condition": {
                "allOf": [
                    library,
                    {
                        "releaseDate": {
                            "operator": "after",
                            "dateTime": "2026-10-21T14:17:31.807Z",
                        }
                    },
                ]
            }
        },
        auth=reader,
        ids=[],
    )

    for facet in ("languages", "age-ratings", "series/release-dates", "sharing-labels"):
        path = f"/api/v1/{facet}"
        add(f"{path}?library_id={liba}", auth=reader)
        add(f"{path}?library_id={liba}&library_id={libb}", auth=reader)
        add(f"{path}?library_id={libb}", auth=reader)
        add(f"{path}?collection_id={coll}", auth=reader)
    for query in ("", f"?series_id={s1}", f"?series_id={s2}"):
        add("/api/v1/tags/book" + query, auth=reader)
    add("/api/v1/claim", auth={})
    add("/api/v1/client-settings/global/list", auth={})
    add("/api/v1/client-settings/global/list", auth=reader)
    add("/api/v1/client-settings/user/list", auth=reader)
    add("/api/v1/client-settings/user/list", auth={}, mode="error", expected_status=401)


def series_list_cases(add, liba, libb, s1, coll, fixture):
    s2, alphabetical, private = fixture
    limited = basic(LIMITED)
    for name, order in [("latest", [s1, s2]), ("new", [s2, s1]), ("updated", [s1])]:
        path = "/api/v1/series/" + name
        for query, members in [
            ("", order),
            ("?sort=metadata.titleSort,desc&unpaged=true", order),
            ("?size=1&page=1", order[1:2]),
            ("?size=1&page=8", []),
            ("?oneshot=true&deleted=false", [s for s in order if s == s2]),
            (f"?library_id={liba}&library_id={libb}", order),
            ("?deleted=true", []),
            ("?search=absent&publisher=unknown", order),
        ]:
            add(path + query, ids=members)
        add(path, auth=basic(AGE_LIMITED), ids=[s for s in order if s == s2])
        add(path, auth=limited, ids=[s1])
        add(path + f"?library_id={libb}", auth=limited, ids=[])
        add(path + "?oneshot=invalid", mode="error")
        add(path, auth={}, mode="error")

    path = f"/api/v1/collections/{coll}/series"
    for query, members in [
        ("", [s2, s1]),
        ("?sort=metadata.titleSort,asc&size=1", [s2]),
        ("?page=1&size=1", [s1]),
        ("?page=2&size=1", []),
        (f"?library_id={liba}", [s1]),
        ("?oneshot=true&search=absent", [s2, s1]),
        (
            "?status=ENDED&language=FR&genre=ADVENTURE&age_rating=12&release_year=2020&complete=true",
            [s1],
        ),
        ("?status=ENDED,HIATUS", [s1]),
        ("?status=HIATUS&status=ONGOING", [s2]),
        ("?age_rating=none", [s2]),
        ("?complete=false", [s2]),
        ("?release_year=2021", []),
        ("?read_status=READ", [s2]),
        ("?read_status=IN_PROGRESS", [s1]),
        ("?publisher=absent", []),
        ("?genre=absent", []),
        ("?tag=absent", []),
        ("?language=ja", []),
        ("?author=Fixture+Author,unknown", []),
        ("?author=unknown,writer&author=Fixture+Author,writer", [s2, s1]),
        ("?author=missing-comma", [s2, s1]),
        ("?deleted=true", []),
    ]:
        add(path + query, ids=members)
    add(path, auth=limited, ids=[s1])
    add(path, auth=basic(AGE_LIMITED), ids=[s2])
    add(path + "?read_status=UNREAD", auth=limited, ids=[s1])
    add(path + f"?library_id={libb}", auth=limited, ids=[])
    add(
        f"/api/v1/collections/{alphabetical}/series?sort=metadata.titleSort,desc",
        ids=[s1, s2],
    )
    add(f"/api/v1/collections/{private}/series", auth=limited, mode="error")
    for suffix in (
        "",
        "?status=invalid",
        "?status=ONGOING,",
        "?release_year=1000000000",
    ):
        add("/api/v1/collections/no-such-collection/series" + suffix, mode="error")
    add(path, auth={}, mode="error")
    for query in ["status=ongoing", "read_status=finished", "complete=invalid"]:
        add(path + "?" + query, mode="error")

    # Verify Spring's pageable fallback, repeated versus comma-separated
    # parameters, and the distinction between binding and controller errors.
    for query in (
        "size=3000",
        "page=-1&size=0",
        "page=oops&size=oops",
        "sort=name,asc&sort=metadata.titleSort,desc",
        "unpaged=yes",
        "deleted=YES",
        "deleted=",
        "deleted=false&deleted=true",
        "library_id=",
        f"library_id={liba},{libb}&library_id={libb}",
        "publisher=F%C3%ADxture+Publisher",
        "genre=ADVENTURE",
        "tag=F%C3%8DXTURE+TAG",
        "author=F%C3%ADXture+Author,WRITER",
        "release_year=invalid",
        "age_rating=invalid",
        "status=",
    ):
        add(f"/api/v1/collections/{coll}/series?{query}")
    for query in (
        "status=ONGOING,",
        "unpaged=",
        "deleted=true,false",
        "release_year=1000000000",
    ):
        add(f"/api/v1/collections/{coll}/series?{query}", mode="error")


def diff(a, b, path="", values=True):
    if type(a) is not type(b):
        return [path + f" type={type(a).__name__}/{type(b).__name__}"]
    if isinstance(a, dict):
        delta = [path + "/" + k + " missing" for k in sorted(a.keys() - b.keys())] + [
            path + "/" + k + " extra" for k in sorted(b.keys() - a.keys())
        ]
        for k in sorted(a.keys() & b.keys()):
            delta.extend(diff(a[k], b[k], path + "/" + k, values))
        return delta
    if isinstance(a, list):
        findings = [path + f" count={len(a)}/{len(b)}"] if len(a) != len(b) else []
        for i, (x, y) in enumerate(zip(a, b)):
            findings.extend(diff(x, y, path + "/" + str(i), values))
        return findings
    if values and a != b:
        return [path + f" value={str(a)[:48]}/{str(b)[:48]}"]
    return []


def projection(body, mode):
    if mode == "json":
        return json.loads(body)
    if mode == "unordered-page":
        data = json.loads(body)
        data["content"].sort(key=lambda item: item["id"])
        return data
    if mode == "feed":
        root = ET.fromstring(body)

        def find(node, key):
            return node.findtext(f"a:{key}", namespaces=ns)

        def links(node):
            output = {}
            for link in node.findall("a:link", ns):
                rel = link.get("rel")
                if rel == "alternate":
                    continue  # OPDS 2 is a later milestone
                uri = urllib.parse.urlsplit(link.get("href"))
                href = urllib.parse.unquote(uri.path)
                if uri.query:
                    href += "?" + urllib.parse.urlencode(
                        sorted(urllib.parse.parse_qsl(uri.query))
                    )
                attr = {
                    key.rsplit("}", 1)[-1]: value
                    for key, value in link.attrib.items()
                    if key not in ("href", "rel", "type")
                    and not key.endswith("lastReadDate")
                }
                output[rel] = {"href": href, "type": link.get("type"), **attr}
            return output

        return {
            "id": find(root, "id"),
            "title": find(root, "title"),
            "links": links(root),
            "entries": [
                {
                    "id": find(entry, "id"),
                    "title": find(entry, "title"),
                    "links": links(entry),
                }
                for entry in root.findall("a:entry", ns)
            ],
        }
    if mode == "xml":
        root = ET.fromstring(body)
        return {"fields": sorted({node.tag.split("}")[-1] for node in root})}
    return body


def compare(context, series_fixture, navigation_fixture, claim_report):
    liba, libb, b1, b2, b3, s1, rl, coll = context
    series_payload = {
        "condition": {
            "allOf": [
                {"deleted": {"operator": "isFalse"}},
                {"collectionId": {"operator": "is", "value": coll}},
            ]
        }
    }
    book_payload = {
        "condition": {
            "allOf": [
                {"deleted": {"operator": "isFalse"}},
                {"libraryId": {"operator": "is", "value": liba}},
            ]
        }
    }
    cases = []

    def add(
        path,
        method="GET",
        data=None,
        mode="json",
        auth=None,
        require_entries=False,
        ids=None,
        expected_status=None,
    ):
        cases.append(
            (path, method, data, mode, auth, require_entries, ids, expected_status)
        )

    for path in (
        "libraries",
        "genres",
        "tags",
        "authors",
        "publishers",
        "collections?unpaged=true",
        f"readlists?search=Fixture&library_id={libb}&sort=name,desc&size=1",
        f"readlists/{rl}",
        f"readlists/{rl}/books?unpaged=true&media_status=READY&deleted=false",
        f"series/{s1}",
        f"series/{s1}/books?unpaged=true&media_status=READY&deleted=false",
        f"books/{b1}",
        f"books/{b1}/pages",
    ):
        add("/api/v1/" + path)
    add("/api/v1/series/list?sort=collection.number,asc", "POST", series_payload)
    add("/api/v1/books/list?sort=metadata.title,asc", "POST", book_payload)
    add(
        "/api/v1/series/list?sort=metadata.titleSort,asc",
        "POST",
        {
            "fullTextSearch": "First Series",
            "condition": {"deleted": {"operator": "isFalse"}},
        },
    )
    add("/api/v1/series/list", "POST", {"fullTextSearch": "漫画别名"})
    add(
        "/api/v1/series/list?sort=metadata.titleSort,asc",
        "POST",
        {
            "condition": {
                "allOf": [
                    {"readStatus": {"operator": "is", "value": "IN_PROGRESS"}},
                    {"tag": {"operator": "is", "value": "fixture tag"}},
                ]
            }
        },
    )
    add(
        "/api/v1/series/list?sort=metadata.titleSort,asc",
        "POST",
        {"condition": {"readStatus": {"operator": "is", "value": "UNREAD"}}},
    )
    s_track, rl_track = (
        f"/api/v2/series/{s1}/read-progress/tachiyomi",
        f"/api/v1/readlists/{rl}/read-progress/tachiyomi",
    )
    for path in (s_track, rl_track):
        add(path)
    for path in (
        f"/api/v1/series/{s1}/thumbnail",
        f"/api/v1/books/{b1}/thumbnail",
        f"/api/v1/readlists/{rl}/thumbnail",
    ):
        add(path, mode="image")
    add(f"/api/v1/books/{b1}/pages/1", mode="bytes")
    add(f"/api/v1/books/{b1}/pages/1?convert=png", mode="bytes")
    add("/api/v1/libraries", mode="error", auth={})
    add(f"/api/v1/books/{b3}", mode="error", auth=basic(LIMITED))
    add(f"/api/v1/books/{b3}/pages/1", mode="error", auth=basic(LIMITED))
    add("/api/v1/books/no-such-book", mode="error")
    add(f"/api/v1/books/{b1}/pages/9", mode="error")
    add(f"/api/v1/books/{b1}/pages/0", mode="error")
    add(f"/api/v1/books/{b1}/pages/-1", mode="error")
    add(f"/api/v1/books/{b1}/pages/1?convert=PNG", mode="bytes")
    add(f"/api/v1/books/{b1}/pages/1?convert=", mode="bytes")
    add(f"/api/v1/books/{b1}/pages/1?convert=unknown", mode="error")
    add(f"/api/v1/readlists?library_id={libb}", auth=basic(LIMITED))
    for path in (
        "catalog",
        "ondeck",
        "keep-reading",
        "series",
        "series/latest",
        "books/latest",
        "libraries",
        "collections",
        "readlists",
        "publishers",
        f"series/{s1}",
        f"libraries/{liba}",
        f"collections/{coll}",
        f"readlists/{rl}",
    ):
        add("/opds/v1.2/" + path, mode="feed")
    add("/opds/v1.2/search", mode="xml")
    for path in (f"books/{b1}/thumbnail", f"books/{b1}/thumbnail/small"):
        add("/opds/v1.2/" + path, mode="image")
    add(f"/opds/v1.2/books/{b1}/pages/0", mode="bytes")
    add(f"/opds/v1.2/books/{b1}/file/Issue%201.cbz", mode="bytes")
    add(f"/opds/v1.2/books/{b1}/file/Issue%201.cbz", mode="error", auth=basic(LIMITED))
    add(f"/opds/v1.2/books/{b1}/pages/0", mode="bytes", auth=basic(LIMITED))
    add(rl_track, "PUT", {"lastBookRead": 2}, mode="status")
    add(rl_track)
    add(s_track, "PUT", {"lastBookNumberSortRead": 2.0}, mode="status")
    add(s_track)
    add(f"/api/v1/books/{b2}/read-progress", "PATCH", {"page": 2}, mode="status")
    add(f"/api/v1/books/{b2}/read-progress", "DELETE", mode="status")
    add(f"/api/v1/books/{b2}")
    add("/opds/v1.2/ondeck", mode="feed", require_entries=True)
    add(
        "/api/v1/series/list?sort=metadata.titleSort,asc",
        "POST",
        {"condition": {"readStatus": {"operator": "is", "value": "READ"}}},
    )

    report = check_cases(cases)
    if navigation_fixture:
        set_progress_dates((b1, b3))
    if series_fixture:
        cases.clear()
        series_list_cases(add, liba, libb, s1, coll, series_fixture)
        legacy_web_cases(add, context, series_fixture)
        search_syntax_cases(add, context, series_fixture)
        add(f"/api/v1/libraries/{liba}")
        add(f"/api/v1/libraries/{liba}", auth=basic(LIMITED))
        add(f"/api/v1/libraries/{libb}", mode="error", auth=basic(LIMITED))
        add("/api/v1/libraries/no-such-library", mode="error")
        add(f"/api/v1/collections/{coll}")
        add(f"/api/v1/collections/{coll}", auth=basic(LIMITED))
        add("/api/v1/collections/no-such-collection", mode="error")
        add(f"/api/v1/books/{b1}/pages/1/thumbnail", mode="image")
        add(f"/api/v1/books/{b1}/pages/0/thumbnail", mode="error")
        add(f"/api/v1/books/{b3}/pages/1/thumbnail", mode="error", auth=basic(LIMITED))
        add(f"/api/v1/books/{b1}/file", mode="bytes")
        add(f"/api/v1/books/{b1}/file/Issue%201.cbz", mode="bytes")
        add(f"/api/v1/books/{b1}/file", mode="error", auth=basic(LIMITED))
        add("/api/v1/books/no-such-book/file", mode="error")

        report.extend(check_cases(cases))

    if navigation_fixture:
        cases.clear()
        global_book_cases(add, context)
        report.extend(check_cases(cases))
        cases.clear()
        book_navigation_cases(add, context, navigation_fixture)
        report.extend(check_cases(cases))
        cases.clear()
        book_navigation_edge_cases(add, context, navigation_fixture)
        report.extend(check_cases(cases))
    if series_fixture:
        # Exercise all three deleted states, including a collection whose only
        # authorized member is deleted, using the two disposable databases.
        for database, column in [
            (old_dir / "database.sqlite", "deleted_date"),
            (root / "new.sqlite", "deleted_at"),
        ]:
            with closing(sqlite3.connect(database)) as db, db:
                db.execute(
                    f"UPDATE series SET {column} = '2024-04-01 00:00:00' WHERE id=?",
                    (s1,),
                )
        s2 = series_fixture[0]
        cases.clear()
        for path, order in [
            (f"collections/{coll}/series", [s2, s1]),
            ("series/latest", [s1, s2]),
            ("series/new", [s2, s1]),
            ("series/updated", [s1]),
        ]:
            base = "/api/v1/" + path
            add(base, ids=order)
            add(base + "?deleted=true", auth=basic(LIMITED), ids=[s1])
            add(base + "?deleted=false", ids=[s for s in order if s != s1])
        report.extend(check_cases(cases))
    if navigation_fixture:
        report.extend(
            check_deck_and_references(
                add, cases, context, series_fixture, navigation_fixture
            )
        )
        second_only = next(
            item["id"]
            for item in result("/api/v1/readlists?unpaged=true")["content"]
            if item["name"] == "Fixture Second"
        )
        setup_member_filters(context)
        cases.clear()
        book_member_cases(add, context, series_fixture, navigation_fixture, second_only)
        report.extend(check_cases(cases))
        for database in (old_dir / "database.sqlite", root / "new.sqlite"):
            with closing(sqlite3.connect(database)) as db, db:
                db.execute(
                    "DELETE FROM readlist_book WHERE readlist_id=?", (second_only,)
                )
                db.execute(
                    "UPDATE readlist SET book_count=0 WHERE id=?", (second_only,)
                )
        cases.clear()
        add(f"/api/v1/readlists/{second_only}/books", ids=[])
        add(
            f"/api/v1/readlists/{second_only}/books",
            auth=basic(LIMITED),
            mode="error",
            expected_status=404,
        )
        report.extend(check_cases(cases))
        cases.clear()
        seed_w1_filters(context, series_fixture)
        w1_cases(add, context, series_fixture)
        w1_report = check_cases(cases)
        report.extend(w1_report)
        if not any(case["delta"] for case in w1_report):
            check_w1_local(context)
    if series_fixture:
        report.extend(claim_report)
        official = w2_cases(java_host, context, True)
        local = w2_cases(rust_host, context, False)
        report.extend(mutation_report(official, local))
    failed = sum(bool(case["delta"]) for case in report)
    stage = "M4a+M4b" if series_fixture else "M4a"
    print(f"{stage} total={len(report)} pass={len(report) - failed} diff={failed}")
    return report


def check_cases(cases):
    viewers = {
        basic(email)["Authorization"]: label
        for email, label in (
            (LIMITED, "shared-library"),
            (AGE_LIMITED, "age-restricted"),
        )
    }
    report = []
    for path, method, data, mode, auth, require_entries, ids, expected_status in cases:
        old, new = (
            request(host, path, method, data, auth) for host in (java_host, rust_host)
        )
        findings = []
        expected_ok = mode != "error"
        assert (old[0] < 400) == expected_ok, (method, path, old[0], old[2][:180])
        if expected_status is not None:
            assert old[0] == expected_status, (path, old[0], expected_status)
        if ids is not None:
            payload = json.loads(old[2])
            items = (
                payload
                if isinstance(payload, list)
                else payload.get("content", [payload])
            )
            members = [item["id"] for item in items]
            if mode == "unordered-page":
                members.sort()
            assert members == ids, (path, members, ids)
        if require_entries:
            assert projection(old[2], "feed")["entries"], (
                "fixture should have an unread next issue"
            )
        if old[0] != new[0]:
            findings = [f"status={old[0]}/{new[0]}"]
        elif mode in ("feed", "xml", "json", "unordered-page") and old[0] == 200:
            findings = diff(projection(old[2], mode), projection(new[2], mode))
        elif mode == "info" and old[0] == 200:
            findings = diff(json.loads(old[2]), json.loads(new[2]), values=False)
        elif mode == "image" and old[0] == 200:
            if not all(r[2].startswith(b"\xff\xd8") for r in (old, new)):
                findings = ["jpeg signature"]
        elif mode == "bytes" and old[0] == 200 and old[2] != new[2]:
            findings = ["bytes mismatch"]
        report.append(
            {
                "name": f"{method} {path}",
                "kind": mode,
                "viewer": "admin"
                if auth is None
                else viewers.get(auth.get("Authorization"), "anonymous"),
                "statuses": [old[0], new[0]],
                "delta": findings,
            }
        )
        print(
            ("DIFF" if findings else "PASS"),
            method,
            path,
            old[0],
            new[0],
            "; ".join(findings[:12]),
            flush=True,
        )
    return report


def local_port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


class NoOAuthRedirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def w9b_cases(host, mock_oidc, mock_github, *, official, create):
    jar = http.cookiejar.CookieJar()
    browser = urllib.request.build_opener(
        urllib.request.ProxyHandler({}), NoOAuthRedirects(),
        urllib.request.HTTPCookieProcessor(jar),
    )
    evidence, local = {}, {}

    def get(url, headers=None):
        try:
            response = browser.open(urllib.request.Request(url, headers=headers or {}), timeout=12)
        except urllib.error.HTTPError as error:
            response = error
        with response:
            return response.status, response.headers, response.read()

    def destination(headers):
        target = urllib.parse.urlsplit(headers.get("Location", ""))
        assert not target.netloc or target.netloc == urllib.parse.urlsplit(host).netloc
        return target.path + ("?" + target.query if target.query else "")

    def flow(name, error=None, email=None, provider="oidc", *, replay=False, remember=False):
        jar.clear()
        start_status, start_headers, _ = get(
            f"{host}/oauth2/authorization/{provider}?redirect_uri=https://other.invalid"
        )
        if start_status != 302:
            evidence[name] = (start_status, None)
            return
        authorization = start_headers["Location"]
        auth_url = urllib.parse.urlsplit(authorization)
        mock = mock_oidc if provider == "oidc" else mock_github
        assert authorization.startswith(mock.origin + "/authorize?")
        query = dict(urllib.parse.parse_qsl(auth_url.query))
        assert query["redirect_uri"] == f"{host}/login/oauth2/code/{provider}"
        if not official:
            assert query["code_challenge_method"] == "S256" and len(query["code_challenge"]) == 43
        if provider == "oidc":
            assert query["nonce"]
        query["fixture"] = name
        if email is not None:
            query["fixture_email"] = email
        assert query["state"]
        _, authorized_headers, _ = get(urllib.parse.urlunsplit(
            auth_url._replace(query=urllib.parse.urlencode(query))
        ))
        callback = authorized_headers["Location"]
        if remember:
            callback += "&remember-me=true"
        status, headers, _ = get(callback)
        target = destination(headers)
        cookies = headers.get_all("Set-Cookie", [])
        remembered = next((
            cookie for cookie in cookies
            if cookie.startswith("komga-remember-me=") and "Max-Age=0" not in cookie
        ), None)
        assert bool(remembered) == remember, (name, official, target)
        if error is None:
            if target == "/?server_redirect=Y":
                me_status, _, body = get(host + "/api/v2/users/me")
                assert me_status == 200
                me = json.loads(body)
                me.pop("id")  # Created independently on each server.
                me["roles"].sort()
                provider_name = "Fixture OIDC" if provider == "oidc" else "Fixture GitHub"
                activity_status, _, activity = get(host + "/api/v2/users/me/authentication-activity?unpaged=true")
                assert activity_status == 200
                count = sum(
                    row["success"] and row["source"] == f"OAuth2:{provider_name}"
                    for row in json.loads(activity)["content"]
                )
                # Repeated logins as the same account accumulate successful activity.
                assert count >= 1
                if remembered:
                    jar.clear()
                    assert get(host + "/api/v2/users/me", {"Cookie": remembered.split(";", 1)[0]})[0] == 200
                if not official:
                    session = next(cookie for cookie in cookies if cookie.startswith("KOMGA-SESSION="))
                    assert "HttpOnly" in session and "SameSite=Lax" in session
                    token = session.split(";", 1)[0].split("=", 1)[1]
                    jar.clear()
                    assert get(host + "/api/v2/users/me", {"X-Auth-Token": token})[0] == 200
                evidence[name] = (status, {"target": target, "me": me, "activity": provider_name})
            else:
                evidence[name] = (status, {"target": target})
        else:
            assert get(host + "/api/v2/users/me")[0] == 401
            assert target == f"/login?server_redirect=Y&error={error}", (name, official, target)
            evidence[name] = (status, {"target": target})
        if replay:
            # Resend the original login cookie and callback after its consumption.
            cookie = start_headers["Set-Cookie"].split(";", 1)[0]
            replay_status, replay_headers, _ = get(callback, {"Cookie": cookie})
            replay_target = destination(replay_headers)
            assert replay_target == "/login?server_redirect=Y&error=authorization_request_not_found"
            evidence["replay"] = (replay_status, {"target": replay_target})

    def users():
        status, _, body = request(host, "/api/v2/users?unpaged=true")
        assert status == 200
        payload = json.loads(body)
        return {user["email"] for user in payload}

    def local_case(name, **options):
        flow(name, **options)
        status, payload = evidence.pop(name)
        assert status == 302, (name, status)
        assert payload["target"] == (
            f"/login?server_redirect=Y&error={options['error']}"
            if options.get("error") else "/?server_redirect=Y"
        ), (name, payload["target"])
        local[name] = (status, payload)

    status, _, body = get(host + "/api/v1/oauth2/providers")
    evidence["provider list"] = (status, sorted(json.loads(body), key=lambda item: item["registrationId"]))
    if not create:
        original_users = users()
        flow("existing email case", replay=True)
        flow("explicit callback remember-me", remember=True)
        flow("new email blocked", "ERR_1025", "blocked@example.invalid")
        flow("unverified email", "ERR_1026")
        flow("missing verification", "ERR_1027")
        flow("missing email", "ERR_1028")
        flow("state", "authorization_request_not_found")
        flow("nonce", "invalid_nonce")
        for name in ("audience", "expired", "issuer", "signature", "none", "symmetric"):
            flow(name, "invalid_id_token")
        flow("github verified primary email", provider="github")
        flow("github no verified email", "ERR_1024", provider="github")
        assert users() == original_users
        if not official:
            reads = mock_oidc.jwks_reads
            local_case("JWKS cached")
            assert mock_oidc.jwks_reads == reads
            mock_oidc.kid = "rotated-fixture-key"
            local_case("JWKS rotated")
            assert mock_oidc.jwks_reads == reads + 1
            local_case("unknown key", error="invalid_id_token")
            assert mock_oidc.jwks_reads == reads + 2
            local_case("bad PKCE", error="invalid_token_response")
            local_case("oversized token payload", error="invalid_token_response")
            local_case("oversized chunked token payload", error="invalid_token_response")
            local_case("unadvertised algorithm", error="invalid_id_token")
            local_case("userinfo subject mismatch", error="invalid_user_info_response")
            local_case("userinfo verification for a different address", error="ERR_1027")
            local_case("userinfo email fallback")
            status, _, body = request(host, "/api/v2/users?unpaged=true")
            assert status == 200
            reader = next(user for user in json.loads(body) if user["email"] == LIMITED)
            assert request(host, f"/api/rr/v1/admin/users/{reader['id']}/disabled", "PATCH", {"disabled": True})[0] == 204
            local_case("disabled user", error="account_disabled")
            assert users() == original_users
    else:
        original_users = users()
        flow("new email created", email="Created@Example.invalid")
        flow("created email matched again", email="CREATED@EXAMPLE.INVALID")
        flow("unverified email", email="unverified@example.invalid")
        flow("missing verification", email="missing-verify@example.invalid")
        flow("github new email", email="github-created@example.invalid", provider="github")
        assert users() - original_users == {
            "Created@Example.invalid", "unverified@example.invalid",
            "missing-verify@example.invalid", "github-created@example.invalid",
        }
    return evidence, local


def w9b_compare(opts, directory):
    from w9b_provider import provider

    reports = []
    with provider("oidc") as oidc, provider("github") as github:
        for mode in ("defaults", "creation"):
            create = mode == "creation"
            where = directory / f"w9b-{mode}"
            where.mkdir()
            java_port, rust_port = local_port(), local_port()
            while java_port == rust_port:
                rust_port = local_port()
            java = f"http://127.0.0.1:{java_port}"
            rust = f"http://127.0.0.1:{rust_port}"
            settings = [
                "--server.address=127.0.0.1", f"--server.port={java_port}",
                f"--komga.oauth2-account-creation={str(create).lower()}",
                f"--komga.oidc-email-verification={str(not create).lower()}",
            ]
            secret_registrations = {}
            config = f'[oauth2]\npublic_url = "{rust}"\n'
            for key, fixture, name, scopes in (
                ("oidc", oidc, "Fixture OIDC", ["openid", "email"]),
                ("github", github, "Fixture GitHub", ["user:email"]),
            ):
                registration = f"spring.security.oauth2.client.registration.{key}"
                endpoint = f"spring.security.oauth2.client.provider.{key}"
                settings += [
                    f"--{registration}.provider={key}",
                    f"--{registration}.client-id=fixture-client",
                    f"--{registration}.client-name={name}",
                    f"--{registration}.authorization-grant-type=authorization_code",
                    f"--{registration}.client-authentication-method=client_secret_basic",
                    f"--{registration}.redirect-uri={{baseUrl}}/login/oauth2/code/{{registrationId}}",
                    f"--{registration}.scope={','.join(scopes)}",
                ]
                secret_registrations[key] = {"client-secret": fixture.secret}
                if key == "oidc":
                    settings += [f"--{endpoint}.issuer-uri={fixture.origin}"]
                else:
                    settings += [
                        f"--{endpoint}.authorization-uri={fixture.origin}/authorize",
                        f"--{endpoint}.token-uri={fixture.origin}/token",
                        f"--{endpoint}.user-info-uri={fixture.origin}/user",
                        f"--{endpoint}.user-name-attribute=id",
                    ]
                config += (
                    f'\n[[oauth2.providers]]\nid = "{key}"\nname = "{name}"\ntype = "{key}"\n'
                    f'client_id = "fixture-client"\nissuer = "{fixture.origin}"\nscopes = {json.dumps(scopes)}\n'
                )
            config_path = where / "komga.toml"
            config_path.write_text(config)
            github_secret_file = where / "github.secret"
            with os.fdopen(os.open(github_secret_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as secret_file:
                secret_file.write(github.secret + "\n")
            old = start(
                [opts.java, "-Duser.timezone=UTC", "-jar", str(opts.jar), *settings],
                os.environ | {"KOMGA_CONFIGDIR": str(where / "java"), "SPRING_APPLICATION_JSON": json.dumps({
                    "spring.security.oauth2.client.registration": secret_registrations,
                })},
                where / "java.log",
            )
            try:
                health(java, "/actuator/health", old)
                new = start(
                    [str(opts.binary), "--config", str(config_path)],
                    os.environ | {
                        "KOMGA_RS_BIND_ADDR": f"127.0.0.1:{rust_port}",
                        "KOMGA_RS_DB_PATH": str(where / "rust.sqlite"),
                        "KOMGA_RS_DATA_DIR": str(where / "data"),
                        "KOMGA_RS_CACHE_DIR": str(where / "cache"),
                        "KOMGA_RS_OAUTH2_ACCOUNT_CREATION": str(create).lower(),
                        "KOMGA_RS_OIDC_EMAIL_VERIFICATION": str(not create).lower(),
                        "KOMGA_RS_OAUTH2_OIDC_CLIENT_SECRET": oidc.secret,
                        "KOMGA_RS_OAUTH2_GITHUB_CLIENT_SECRET_FILE": str(github_secret_file),
                    },
                    where / "rust.log",
                )
                try:
                    health(rust, "/api/health", new)
                    for host in (java, rust):
                        assert request(host, "/api/v1/claim", "POST", headers={
                            "X-Komga-Email": ADMIN, "X-Komga-Password": PW,
                        })[0] in (200, 201, 204)
                        assert request(host, "/api/v2/users", "POST", {
                            "email": LIMITED, "password": PW,
                        })[0] in (200, 201, 202)
                    old_results, _ = w9b_cases(java, oidc, github, official=True, create=create)
                    new_results, local = w9b_cases(rust, oidc, github, official=False, create=create)
                    compared = mutation_report(old_results, new_results, "W9b " + mode, {})
                    for row in compared:
                        name = row["name"]
                        row["official"] = old_results[name][1]
                        row["rust"] = new_results[name][1]
                    reports += compared
                    for name, (status, payload) in local.items():
                        reports.append({
                            "name": name, "kind": "W9b Rust", "viewer": "anonymous",
                            "statuses": [None, status], "delta": [], "rust": payload,
                        })
                        print("PASS W9b Rust", name, status, flush=True)
                finally:
                    close(new)
            finally:
                close(old)
    return reports


def m5b1_cases(host, context):
    lib, other_lib, book, _, other_book, series, readlist, collection = context
    evidence = {}
    prefix = "/opds/v2"

    def normalize(item):
        if isinstance(item, dict):
            return {key: normalize(value) for key, value in item.items() if key != "modified"}
        if isinstance(item, list):
            return [normalize(value) for value in item]
        if isinstance(item, str):
            return item.removeprefix(host)
        return item

    def call(name, path, method="GET", auth=None, data=None):
        status, headers, body = request(host, path, method, data, auth)
        media = headers.get("Content-Type", "").split(";")[0]
        if status in (200, 401) and media.startswith("application/opds"):
            payload = normalize(json.loads(body))
            if "groups" in payload:
                # Sources assign creation times independently for items discovered in the same scan.
                for group in payload["groups"]:
                    if group["metadata"]["title"] in ("Latest Books", "Latest Series"):
                        for key in ("publications", "navigation"):
                            if key in group:
                                group[key].sort(key=lambda item: json.dumps(item, sort_keys=True))
        elif status == 200 and media.endswith("json"):
            payload = normalize(json.loads(body)) if body else None
        else:
            payload = None
        evidence[name] = (status, [media, headers.get("WWW-Authenticate"), payload]
                          if status in (200, 401) and path.startswith(prefix) else payload)

    call("anonymous challenge", prefix + "/catalog", auth={})
    call("auth document", prefix + "/auth", auth={})
    call("root catalog", prefix + "/catalog", auth=basic(LIMITED))
    for section in ("", "/keep-reading", "/on-deck", "/books/latest", "/series/latest",
                    "/browse", "/collections", "/readlists"):
        for base in ("/libraries", f"/libraries/{lib}"):
            call(base + section, prefix + base + section, auth=basic(LIMITED))
    for path in (f"/collections/{collection}", f"/readlists/{readlist}", f"/series/{series}",
                 f"/series/{series}?page=1&size=1", "/search?query=First%20Series",
                 f"/books/{book}/pages/1", f"/books/{book}/thumbnail",
                 f"/books/{book}/manifest", f"/books/{book}/manifest/divina",
                 f"/books/{book}/manifest/epub", f"/books/{book}/manifest/pdf"):
        call(path, prefix + path, auth=basic(LIMITED))
    call("unshared library", prefix + f"/libraries/{other_lib}", auth=basic(LIMITED))
    call("unshared book", prefix + f"/books/{other_book}/manifest", auth=basic(LIMITED))
    call("download role required", prefix + f"/books/{book}/file", auth=basic(LIMITED))
    call("KOReader registration disabled", "/koreader/users/create", "POST", auth={})
    call("KOReader absent authentication", "/koreader/users/auth", auth={})
    call("KOReader Basic is not a sync key", "/koreader/users/auth")
    call("KOReader invalid key", "/koreader/users/auth", auth={"X-Auth-User": "invalid-fixture-key"})
    return evidence


def m5b2_cases(host, db_path, shelf, epub):
    series = shelf / "Shelf"
    series.mkdir(parents=True)
    (series / "Nav.epub").write_bytes(epub.read_bytes())
    status, _, body = request(host, "/api/v1/libraries", "POST", {
        "name": "M5b-2", "root": str(shelf), "scanEpub": True, "hashKoreader": True,
    })
    assert status == 200, status
    library = json.loads(body)["id"]
    books = []

    def ready():
        status, _, body = request(host, "/api/v1/books/list?unpaged=true", "POST", {
            "condition": {"libraryId": {"operator": "is", "value": library}},
        })
        assert status == 200, status
        books[:] = json.loads(body)["content"]
        return len(books) == 1 and books[0]["media"]["status"] == "READY"

    assert wait_w6b(ready)
    book = books[0]["id"]
    email = "kobo@example.invalid"
    status, _, _ = request(host, "/api/v2/users", "POST", {
        "email": email, "password": PW, "roles": ["KOBO_SYNC", "FILE_DOWNLOAD", "KOREADER_SYNC"],
        "sharedLibraries": {"all": False, "libraryIds": [library]},
    })
    assert status in (200, 201, 202), status
    status, _, body = request(host, "/api/v2/users/me/api-keys", "POST", {"comment": "Kobo"}, basic(email))
    assert status == 200, status
    key = json.loads(body)["key"]
    prefix = f"/kobo/{key}"
    evidence = {}

    def call(name, path, *, method="GET", data=None, headers=None, project=None):
        status, reply, body = request(host, path, method, data, headers if headers is not None else {"Accept": "*/*"})
        evidence[name] = (status, project(reply, body) if status == 200 and project else None)
        return reply.get("X-Kobo-SyncToken")

    def sync_shape(_, body):
        return [{kind: (
            value["BookEntitlement"]["IsRemoved"] if "BookEntitlement" in value else True
        )} for item in json.loads(body) for kind, value in item.items()]

    call("invalid path key", "/kobo/invalid/ping")
    call("ping", prefix + "/ping", project=lambda _, body: body.decode())
    call("initialization", prefix + "/v1/initialization", project=lambda h, b: {
        "api_token": h["X-Kobo-ApiToken"],
        "resources": sorted(json.loads(b)["Resources"]),
    })
    call("device auth", prefix + "/v1/auth/device", method="POST", data={"UserKey": "mock"},
         project=lambda _, body: {k: (v if k in ("TokenType", "UserKey") else bool(v))
                                  for k, v in json.loads(body).items()})
    sync = prefix + "/v1/library/sync"
    token = call("full sync", sync, project=sync_shape)
    token = call("steady sync", sync, headers={"X-Kobo-SyncToken": token} if token else None, project=sync_shape)
    metadata = prefix + f"/v1/library/{book}/metadata"
    state = prefix + f"/v1/library/{book}/state"
    resource = f"/api/v1/books/{book}"
    call("metadata", metadata,
         project=lambda _, body: [{k: v for k, v in item.items() if k in
                                   {"Title", "Description", "Language", "Categories", "Publisher"}}
                                  for item in json.loads(body)])
    def cover_id():
        status, _, payload = request(host, metadata, headers={})
        return json.loads(payload)[0].get("CoverImageId") if status == 200 else None

    if token:
        assert wait_w6b(lambda: bool(cover_id()))
        thumbnail = prefix + f"/v1/books/{cover_id()}/thumbnail/128/128"
        for quality in ("", "/80"):
            call("JPEG cover" + quality, thumbnail + quality + "/false/image.jpg",
                 project=lambda h, b: [h.get_content_type(), b.startswith(b"\xff\xd8")])

    call("empty reading state", state,
         project=lambda _, body: [v["StatusInfo"]["Status"] for v in json.loads(body)])
    call("download", prefix + f"/v1/books/{book}/file/epub?convert_kepub=false",
         project=lambda _, body: body == epub.read_bytes())
    status, _, payload = request(host, resource + "/positions")
    assert status == 200
    locators = json.loads(payload)["positions"]
    position = next(pos for pos in locators if pos["locations"]["totalProgression"] >= 0.4)
    now = "2098-01-01T00:00:00Z"
    update = {
        "EntitlementId": book, "LastModified": now,
        "CurrentBookmark": {
            "LastModified": now, "Location": {"Source": position["href"], "Type": "KoboSpan", "Value": "kobo.1.2"},
            "ContentSourceProgressPercent": position["locations"]["progression"] * 100,
            "ProgressPercent": 10,
        },
        "StatusInfo": {"LastModified": now, "Status": "Reading"},
        "Statistics": {"LastModified": now, "SpentReadingMinutes": 30},
    }
    call("Kobo writes reading state", state, method="PUT", data={"ReadingStates": [update]},
         project=lambda _, b: json.loads(b)["RequestResult"])
    call("Kobo reads reading state", state, project=lambda _, b: [
        (item["StatusInfo"]["Status"], item["CurrentBookmark"]["Location"]["Value"],
         round(item["CurrentBookmark"]["ProgressPercent"], 3),
         "SpentReadingMinutes" in item["Statistics"]) for item in json.loads(b)
    ])
    call("reading delta", sync, headers={"X-Kobo-SyncToken": token} if token else None, project=sync_shape)
    call("Kobo progress via REST", resource, headers=basic(email), project=lambda _, b: {
        k: v for k, v in json.loads(b)["readProgress"].items() if k in ("page", "completed", "deviceName")
    })
    call("Kobo progression via REST", resource + "/progression", headers=basic(email),
         project=lambda _, b: json.loads(b)["locator"]["koboSpan"])

    def scanned_hash():
        with closing(sqlite3.connect(db_path.as_uri() + "?mode=ro", uri=True)) as db:
            row = db.execute("SELECT file_hash_koreader FROM book WHERE id=?", (book,)).fetchone()
            return row and row[0]

    assert wait_w6b(lambda: bool(scanned_hash()))
    call("Kobo progress via KOReader", f"/koreader/syncs/progress/{scanned_hash()}",
         headers={"X-Auth-User": key}, project=lambda _, b: {
             k: v for k, v in json.loads(b).items() if k in ("progress", "percentage", "device")
         })
    call("stale reading update", state, method="PUT", data={"ReadingStates": [update]},
         project=lambda _, b: json.loads(b)["RequestResult"])
    update["LastModified"] = "2098-01-02T00:00:00Z"
    update["StatusInfo"]["Status"] = "Finished"
    call("Kobo finishes book", state, method="PUT", data={"ReadingStates": [update]},
         project=lambda _, b: json.loads(b)["RequestResult"])
    call("Kobo reads finished state", state,
         project=lambda _, b: json.loads(b)[0]["StatusInfo"]["Status"])
    call("proxy disabled", prefix + "/v1/synthetic/unknown", project=lambda _, b: json.loads(b))
    call("reset", "/api/v1/syncpoints/me", method="DELETE", headers=basic(email))
    token = call("full after reset", sync, headers={"X-Kobo-SyncToken": token} if token else None,
                 project=sync_shape)
    status, _, _ = request(host, f"/api/v1/libraries/{library}", "DELETE")
    assert status in (202, 204), status
    assert wait_w6b(lambda: request(host, f"/api/v1/libraries/{library}")[0] == 404)
    call("deletion delta", sync, headers={"X-Kobo-SyncToken": token} if token else None, project=sync_shape)
    return evidence


def m5b2_compare(java, rust, source, target, root):
    fixture = root / "m5b2-epub"
    generate_epub(fixture)
    return mutation_report(
        m5b2_cases(java, source, root / "m5b2-java", fixture / "Nav.epub"),
        m5b2_cases(rust, target, root / "m5b2-rust", fixture / "Nav.epub"),
        "M5b-2", {},
    )


def m5b1_sync_cases(host, db_path, shelf, fixture, replacement, *, official):
    evidence = {}
    series = shelf / "Series"
    series.mkdir(parents=True)
    for path in fixture.iterdir():
        (series / path.name).write_bytes(path.read_bytes())
    status, _, body = request(host, "/api/v1/libraries", "POST", {
        "name": "M5b-1 fixtures", "root": str(shelf), "hashKoreader": True,
        "scanCbx": True, "scanEpub": True, "scanPdf": True, "analyzeDimensions": True,
    })
    assert status == 200, (status, body[:220])
    library = json.loads(body)["id"]
    books = {}
    hashes = {}

    def ready():
        status, _, body = request(host, "/api/v1/books/list?unpaged=true", "POST", {
            "condition": {"libraryId": {"operator": "is", "value": library}},
        })
        assert status == 200, (status, body[:220])
        books.update((book["name"], book) for book in json.loads(body)["content"])
        with closing(sqlite3.connect(db_path.as_uri() + "?mode=ro", uri=True)) as db:
            hashes.update(db.execute(
                "SELECT name,file_hash_koreader FROM book WHERE library_id=?", (library,)
            ).fetchall())
        return len(books) == 3 and all(
            book["media"]["status"] == "READY" and hashes.get(name)
            for name, book in books.items()
        )

    assert wait_w6b(ready), (books.keys(), hashes.keys())
    email = "kosync@example.invalid"
    status, _, body = request(host, "/api/v2/users", "POST", {
        "email": email, "password": PW, "roles": ["KOREADER_SYNC", "PAGE_STREAMING", "FILE_DOWNLOAD"],
        "sharedLibraries": {"all": False, "libraryIds": [library]},
    })
    assert status in (200, 201, 202), status
    reader = basic(email)
    status, _, body = request(host, "/api/v2/users/me/api-keys", "POST", {"comment": "KOReader"}, reader)
    assert status == 200, status
    key = json.loads(body)["key"]
    kosync = {"X-Auth-User": key, "X-Auth-Key": hashlib.md5(PW.encode()).hexdigest()}
    key_auth = {"X-Api-Key": key}

    def call(name, path, method="GET", data=None, auth=kosync, project=None):
        status, headers, body = request(host, path, method, data, auth)
        evidence[name] = (status, project(headers, body) if project else None)
        return status

    sync = "/koreader/syncs/progress"
    call("KOReader API key authorization", "/koreader/users/auth", project=lambda _, body: json.loads(body))
    call("KOReader key with unrelated password MD5", "/koreader/users/auth",
         auth={"X-Auth-User": key, "X-Auth-Key": "0" * 32}, project=lambda _, body: json.loads(body))
    call("KOReader user email and password MD5", "/koreader/users/auth",
         auth={"X-Auth-User": email, "X-Auth-Key": kosync["X-Auth-Key"]})
    call("KOReader ordinary API key header", "/koreader/users/auth", auth=key_auth)
    call("KOReader unknown document", sync + "/" + "0" * 32)

    for name, initial in (("Issue", "2"), ("Pages", "2"), ("Nav", "/body/DocFragment[2]/body/p[1].0")):
        book = books[name]
        doc = hashes[name]
        book_path = f"/api/v1/books/{book['id']}"
        opds_path = f"/opds/v2/books/{book['id']}"
        lookup = f"{sync}/{doc}"
        evidence[name + " partial MD5 from scan"] = (200, doc)
        call(name + " empty progress", lookup)
        upload = {"document": doc, "progress": initial, "percentage": 0.6,
                  "device": "KOReader fixture", "device_id": "fixture-device"}
        call(name + " upload", sync, "PUT", upload)
        progress_json = lambda _, body: json.loads(body) if body else None
        call(name + " download", lookup, project=progress_json)
        call(name + " visible via read-progress", book_path, auth=reader,
             project=lambda _, body: {key: json.loads(body)["readProgress"][key]
                                      for key in ("page", "completed")} if body else None)
        def uploaded_progression(_, body):
            result = {k:v for k,v in json.loads(body).items() if k != "modified"}
            if name != "Nav":
                # The JAR drops locators whose required href/type serialize as empty.
                # The Rust server must expose the uploaded page through progression.
                expected = {} if official else {"locations":{"position":2}}
                assert result["locator"] == expected, result
            return result

        call(name + " visible via progression", book_path + "/progression", auth=reader, project=uploaded_progression)
        call(name + " progression alias", opds_path + "/progression", auth=key_auth, project=uploaded_progression)
        locator = {
            "href":"OPS/one.xhtml","type":"application/xhtml+xml","locations":{"progression":0},
        } if name == "Nav" else {
            "href":"03.png" if name == "Issue" else "pages/3/raw",
            "type":"image/png" if name == "Issue" else "application/pdf",
            "locations":{"position":3,"totalProgression":0.8},
        }
        call(name + " progression write", opds_path + "/progression", "PUT", {
            "device": {"id":"progression-fixture","name":"Readium fixture"},
            "modified": "2098-01-01T00:00:00Z", "locator": locator,
        }, key_auth)
        call(name + " pull progression write", lookup, project=progress_json)

        def publication(headers, body):
            def normalize(value):
                if isinstance(value, dict):
                    return {k: normalize(v) for k, v in value.items() if k != "modified"}
                if isinstance(value, list):
                    return [normalize(v) for v in value]
                if isinstance(value, str):
                    return value.removeprefix(host).replace(book["id"], "BOOK").replace(book["seriesId"], "SERIES")
                return value
            return (headers.get("Content-Type", "").split(";")[0],
                    normalize(json.loads(body)) if body else None)

        call(name + " OPDS manifest via API key", opds_path + "/manifest", auth=key_auth, project=publication)
        if name == "Nav":
            call("EPUB OPDS explicit manifest", opds_path + "/manifest/epub", auth=key_auth, project=publication)
            call("EPUB resource via OPDS", opds_path + "/resource/OPS/one.xhtml", auth=key_auth,
                 project=lambda h, body: (h.get("Content-Type", "").split(";")[0], hashlib.sha256(body).hexdigest()))
        if name == "Pages":
            call("PDF OPDS explicit manifest", opds_path + "/manifest/pdf", auth=key_auth, project=publication)
            call("PDF raw page via OPDS", opds_path + "/pages/1/raw", auth=key_auth,
                 project=lambda h, body: (h.get("Content-Type", "").split(";")[0], body.startswith(b"%PDF-")))
        if name == "Issue":
            call("CBZ download", opds_path + "/file", auth=key_auth,
                 project=lambda h, body: (h.get("Content-Type"), hashlib.sha256(body).hexdigest()))
            call("CBZ download alias", opds_path + "/file/Issue.cbz", auth=key_auth,
                 project=lambda h, body: (h.get("Content-Type"), hashlib.sha256(body).hexdigest()))
            call("Legacy read progress write", book_path + "/read-progress", "PATCH", {"page":1}, reader)
            call("KOReader after legacy read progress write", lookup, project=progress_json)

    issue = series / "Issue.cbz"
    previous = hashes["Issue"]
    staged = issue.with_suffix(".tmp")
    staged.write_bytes(replacement)
    staged.replace(issue)
    assert request(host, f"/api/v1/libraries/{library}/scan", "POST")[0] == 202
    assert wait_w6b(lambda: ready() and hashes["Issue"] != previous)
    evidence["Modified file partial MD5"] = (200, hashes["Issue"])
    call("Old hash after scan", f"{sync}/{previous}")
    (series / "Issue-copy.cbz").write_bytes(issue.read_bytes())
    assert request(host, f"/api/v1/libraries/{library}/scan", "POST")[0] == 202

    def duplicate_ready():
        with closing(sqlite3.connect(db_path.as_uri() + "?mode=ro", uri=True)) as db:
            return db.execute("SELECT count(*) FROM book WHERE library_id=? AND file_hash_koreader=?",
                              (library, hashes["Issue"])).fetchone()[0] == 2

    assert wait_w6b(duplicate_ready)
    call("Duplicate hash read", f"{sync}/{hashes['Issue']}")
    call("Duplicate hash write", sync, "PUT", {
        "document":hashes["Issue"], "progress":"1","percentage":0.1,"device":"fixture","device_id":"fixture"
    })
    return evidence


def m5b1_sync_compare(java, rust, source, target, root, output):
    fixture = root / "m5b1-files"
    fixture.mkdir()
    epub = root / "m5b1-epub-generator"
    pdf = root / "m5b1-pdf-generator"
    generate_epub(epub)
    generate_pdf(pdf)
    for path in (epub / "Nav.epub", pdf / "Pages.pdf"):
        (fixture / path.name).write_bytes(path.read_bytes())
    for path, size in ((fixture / "Issue.cbz", 80_000), (root / "m5b1-replacement.cbz", 90_000)):
        with zipfile.ZipFile(path, "w", zipfile.ZIP_STORED) as comic:
            comic.writestr("fixture.txt", bytes((n // 128) % 251 for n in range(size)))
            for page in range(1, 4):
                comic.writestr(f"{page:02}.png", png)
    replacement = (root / "m5b1-replacement.cbz").read_bytes()
    results = {}
    for name, host, database in (("official", java, source), ("rust", rust, target)):
        results[name] = m5b1_sync_cases(host, database, root / f"m5b1-{name}", fixture, replacement,
                                       official=name == "official")
        if output:
            output.mkdir(parents=True, exist_ok=True)
            (output / "m5b1-sync.json").write_text(json.dumps(results, indent=2) + "\n")
    official, rust = results["official"], results["rust"].copy()
    page_locators = {
        f"{book} {case}": 200 for book in ("Issue", "Pages")
        for case in ("visible via progression", "progression alias")
    }
    for name in page_locators:
        status, payload = rust[name]
        rust[name] = (status, payload | {"locator": {}})
    return mutation_report(official, rust, "M5b-1 Sync", page_locators)


def run(opts):
    java_port = local_port()
    rust_port = local_port()
    while rust_port == java_port:
        rust_port = local_port()

    global root, java_host, rust_host, old_dir
    java_host = f"http://127.0.0.1:{java_port}"
    rust_host = f"http://127.0.0.1:{rust_port}"
    with tempfile.TemporaryDirectory(prefix="komga-m4a-contract-") as directory:
        root = Path(directory)
        old_dir = root / "upstream"
        old_dir.mkdir()
        rust_fonts = root / "custom-fonts"
        if opts.m4b:
            m2b3_font_directory(old_dir / "fonts")
            m2b3_font_directory(rust_fonts, reject_symlinks=True)
        old = start(
            [
                opts.java,
                "-Duser.timezone=UTC",
                "-jar",
                str(opts.jar),
                "--server.address=127.0.0.1",
                f"--server.port={java_port}",
            ],
            os.environ | {"KOMGA_CONFIGDIR": str(old_dir)},
            root / "java.log",
        )
        try:
            health(java_host, "/actuator/health", old)
            claim_report = []
            if opts.m4b:
                claim_env = os.environ | {
                    "KOMGA_RS_BIND_ADDR": f"127.0.0.1:{rust_port}",
                    "KOMGA_RS_DB_PATH": str(root / "claim.sqlite"),
                    "KOMGA_RS_CACHE_DIR": str(root / "claim-cache"),
                    "KOMGA_RS_WEB_DIST_DIR": str(root / "absent"),
                }
                claim_app = start([str(opts.binary)], claim_env, root / "claim.log")
                try:
                    health(rust_host, "/api/health", claim_app)
                    claim_report = mutation_report(w2_claim(java_host, True), w2_claim(rust_host, False))
                finally:
                    close(claim_app)
            context = setup()
            series_fixture = setup_series_lists(context) if opts.m4b else None
            navigation_fixture = setup_book_navigation(context) if opts.m4b else None
            if opts.m4b:
                result(
                    "/api/v1/client-settings/global",
                    "PATCH",
                    {
                        "fixture.public": {"value": "false", "allowUnauthorized": True},
                        "fixture.private": {
                            "value": "server-only",
                            "allowUnauthorized": False,
                        },
                    },
                )
                for user, value in ((ADMIN, "admin-theme"), (LIMITED, "reader-theme")):
                    assert (
                        request(
                            java_host,
                            "/api/v1/client-settings/user",
                            "PATCH",
                            {"fixture.theme": {"value": value}},
                            basic(user),
                        )[0]
                        == 204
                    )
                result(
                    f"/api/v1/series/{context[5]}/metadata",
                    "PATCH",
                    {"sharingLabels": ["fixture"]},
                )
                seed_w1_catalog(context, series_fixture)
                assert request(java_host, "/api/v1/page-hashes", "PUT", {
                    "hash": "fixture-legacy-hash", "action": "IGNORE", "size": 17,
                })[0] == 202
            migration_cookie = remember_cookie(java_host, basic(AGE_LIMITED)) if opts.m4b else None
            if opts.m4b:
                assert migration_cookie, "official JAR must issue a migration cookie"
                migrated_java = w9_migration(java_host, migration_cookie)
            source = old_dir / "database.sqlite"
            snapshot = root / "snapshot.sqlite"
            with (
                closing(sqlite3.connect(source.as_uri() + "?mode=ro", uri=True)) as db,
                closing(sqlite3.connect(snapshot)) as dst,
            ):
                db.backup(dst)
                assert (
                    dst.execute("PRAGMA journal_mode=DELETE").fetchone()[0] == "delete"
                )
            target = root / "new.sqlite"
            subprocess.run(
                [
                    str(opts.binary),
                    "import-komga",
                    "--source",
                    str(snapshot),
                    "--target",
                    str(target),
                    "--data-dir",
                    str(root / "data"),
                ],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            env = os.environ | {
                "KOMGA_RS_BIND_ADDR": f"127.0.0.1:{rust_port}",
                "KOMGA_RS_DB_PATH": str(target),
                "KOMGA_RS_CACHE_DIR": str(root / "cache"),
                "KOMGA_RS_DATA_DIR": str(root / "data"),
                "KOMGA_RS_FONTS_DATA_DIRECTORY": str(rust_fonts),
                "KOMGA_RS_WEB_DIST_DIR": str(root / "absent"),
                "KOMGA_RS_ALLOW_FILE_WRITES": "true" if opts.m4b else "false",
            }
            new = start([str(opts.binary)], env, root / "rust.log")
            try:
                health(rust_host, "/api/health", new)
                migration_report = mutation_report(
                    migrated_java, w9_migration(rust_host, migration_cookie), "W9", {},
                ) if opts.m4b else []
                if opts.m4b:
                    for library in context[:2]:
                        status, _, body = request(rust_host, f"/api/rr/v1/libraries/{library}")
                        assert status == 200 and json.loads(body)["allowFileWrites"] is False
                if opts.m5b2_only:
                    return int(any(case["delta"] for case in m5b2_compare(java_host, rust_host, source, target, root)))
                m5b1_report = []
                if opts.m4b or opts.m5b1_only:
                    old_opds = m5b1_cases(java_host, context)
                    new_opds = m5b1_cases(rust_host, context)
                    m5b1_report = mutation_report(old_opds, new_opds, "M5b-1", {})
                    if opts.evidence:
                        opts.evidence.mkdir(parents=True, exist_ok=True)
                        for name, evidence in (("official", old_opds), ("rust", new_opds)):
                            (opts.evidence / f"m5b1-{name}.json").write_text(
                                json.dumps(evidence, indent=2) + "\n"
                            )
                    if opts.m5b1_only:
                        m5b1_report += m5b1_sync_compare(java_host, rust_host, source, target, root, opts.evidence)
                        return int(any(case["delta"] for case in m5b1_report))
                w3_report = mutation_report(
                    w3_cases(java_host, context, series_fixture, True),
                    w3_cases(rust_host, context, series_fixture, False), "W3", {},
                ) if opts.m4b else []
                if opts.m4b:
                    with closing(sqlite3.connect(target)) as db:
                        w4_media = db.execute(
                            "SELECT b.path,b.file_size,m.status,b.id FROM book b JOIN media m ON m.book_id=b.id "
                            "WHERE b.id IN (?,?)", context[2:4],
                        ).fetchall()
                report = compare(context, series_fixture, navigation_fixture, claim_report) + w3_report + migration_report + m5b1_report
                if opts.m4b:
                    # Previous sort and filter cases changed the catalog's
                    # filenames, sizes and media status for these two books.
                    with closing(sqlite3.connect(target)) as db, db:
                        db.executemany("UPDATE book SET path=?,file_size=? WHERE id=?",
                                       [(path, size, book) for path, size, _, book in w4_media])
                        db.executemany("UPDATE media SET status=? WHERE book_id=?",
                                       [(status, book) for _, _, status, book in w4_media])
                    report += mutation_report(
                        w4_cases(java_host, context, True),
                        w4_cases(rust_host, context, False), "W4", {},
                    )
                    shelf = root / "W5 shelf"
                    sibling = root / "W5 sibling"
                    (shelf / "Series").mkdir(parents=True)
                    (sibling / "Subdirectory").mkdir(parents=True)
                    (shelf / ".hidden").mkdir()
                    (shelf / "Alias").symlink_to(sibling, target_is_directory=True)
                    fixture = (root / "Shelf A" / "First Series" / "Issue 1.cbz").read_bytes()
                    archive = shelf / "Series" / "issue.cbz"
                    archive.write_bytes(fixture)
                    (shelf / "Series" / "cover.png").write_bytes(png)
                    report += mutation_report(
                        w5_cases(java_host, True, shelf),
                        w5_cases(rust_host, False, shelf), "W5", {},
                    )
                    assert archive.read_bytes() == fixture
                    report += mutation_report(
                        w6a_cases(java_host, True, root / "w6a-java", fixture, png),
                        w6a_cases(rust_host, False, root / "w6a-rust", fixture, png), "W6a",
                        {"import destination conflict": 409, "delete unwritable book": 403},
                    )
                    failed = sum(bool(case["delta"]) for case in report)
                    report += mutation_report(
                        w6b_cases(java_host, True, root / "w6b-java"),
                        w6b_cases(rust_host, False, root / "w6b-rust"), "W6b", {},
                    )
                    failed = sum(bool(case["delta"]) for case in report)
                    report += mutation_report(
                        w8_cases(java_host, True, root / "w8-java", fixture),
                        w8_cases(rust_host, False, root / "w8-rust", fixture), "W8", {},
                    )
                    # W1 filename-sort fixtures used paths with no matching archives.
                    # Restore the JAR's original URLs for W9's positive ZIP checks.
                    with closing(sqlite3.connect(snapshot)) as db:
                        urls = db.execute("SELECT url,id FROM book WHERE id IN (?,?)", context[2:4]).fetchall()
                    with closing(sqlite3.connect(source)) as db, db:
                        db.executemany("UPDATE book SET url=? WHERE id=?", urls)
                    report += mutation_report(
                        w9_cases(java_host, True, context, series_fixture, navigation_fixture),
                        w9_cases(rust_host, False, context, series_fixture, navigation_fixture), "W9", {},
                    )
                    report += mutation_report(
                        m2b1_cases(java_host, True, root / "m2b1-java"),
                        m2b1_cases(rust_host, False, root / "m2b1-rust"), "M2b-1", {},
                    )
                    report += mutation_report(
                        m2b2_cases(java_host, True, root / "m2b2-java"),
                        m2b2_cases(rust_host, False, root / "m2b2-rust"), "M2b-2", {},
                    )
                    report += m2b3_compare(opts, java_host, rust_host, new, old_dir, root, target)
                    report += mutation_report(
                        m2b4_cases(java_host, root / "m2b4-java"),
                        m2b4_cases(rust_host, root / "m2b4-rust"), "M2b-4", {},
                    )
                    report += w9b_compare(opts, root)
                    report += m5b1_sync_compare(java_host, rust_host, source, target, root, opts.evidence)
                    report += m5b2_compare(java_host, rust_host, source, target, root)
                    failed = sum(bool(case["delta"]) for case in report)
                    print(f"M4a+M4b including M5b-2 total={len(report)} pass={len(report) - failed} diff={failed}")
                if opts.evidence:
                    opts.evidence.mkdir(parents=True, exist_ok=True)
                    (opts.evidence / "audit-results.json").write_text(
                        json.dumps(report, indent=2) + "\n"
                    )
                    (opts.evidence / "komga-openapi.json").write_bytes(
                        (root / "komga-openapi.json").read_bytes()
                    )
                return int(any(case["delta"] for case in report))
            finally:
                close(new)
        finally:
            close(old)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--jar", type=lambda path: Path(path).resolve(strict=True), required=True
    )
    parser.add_argument(
        "--binary", type=lambda path: Path(path).resolve(strict=True), required=True
    )
    parser.add_argument("--java", default="java")
    parser.add_argument("--evidence", type=Path)
    parser.add_argument(
        "--m4b", action="store_true", help="also verify the M4b routes"
    )
    parser.add_argument("--m5b2-only", action="store_true", help="run the focused M5b-2 comparison")
    parser.add_argument("--m5b1-only", action="store_true", help="run the focused M5b-1 comparison")
    raise SystemExit(run(parser.parse_args()))
