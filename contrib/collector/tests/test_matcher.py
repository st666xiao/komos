from app.matcher import BookInfo, rank, score_candidate, similarity


def cand(gid, title, title_jpn="", pages=20, tags=(), **kw):
    return {"gid": gid, "token": "0123456789", "title": title, "title_jpn": title_jpn,
            "filecount": str(pages), "tags": list(tags), "posted": "1700000000", **kw}


def test_short_substring_is_not_a_strong_match():
    # v1: "maid" in 任意标题 → 0.9
    assert similarity("Maid", "Maid Cafe Adventure Collection Vol 3") < 0.6


def test_exact_full_title():
    book = BookInfo(["(C102) [Circle (Artist)] Title Here (Parody) [Chinese] [某汉化组]"])
    c = cand(1, "(C102) [Circle (Artist)] Title Here (Parody) [Chinese] [某汉化组]")
    s, ev = score_candidate(book, c)
    assert ev["title"] == "exact_full"
    assert s >= 0.95


def test_japanese_title_matches_via_title_jpn():
    book = BookInfo(["[しあわせ甘味料 (幸田ん)] ヒミツのお茶会 [中国翻訳]"])
    c = cand(1, "[Shiawase Kanmiryou (Kouda N)] Himitsu no Ochakai [Chinese]",
             "[しあわせ甘味料 (幸田ん)] ヒミツのお茶会 [中国翻訳]",
             tags=["language:chinese", "language:translated", "artist:kouda n", "group:shiawase kanmiryou"])
    s, ev = score_candidate(book, c)
    assert s >= 0.8, ev


def test_wrong_artist_penalized():
    book = BookInfo(["[Artist A] Summer Vacation"])
    good = cand(1, "[Artist A] Summer Vacation", tags=["artist:artist a"])
    bad = cand(2, "[Someone Else] Summer Vacation", tags=["artist:someone else"])
    ranked = rank(book, [bad, good])
    assert ranked[0][0]["gid"] == 1
    assert ranked[1][1] < 0.8


def test_romaji_tags_do_not_conflict_with_japanese_names():
    # 书名是日文作者名，候选只有罗马字 artist tag → 不可比，不该惩罚
    book = BookInfo(["[幸田ん] テストタイトル"])
    c = cand(1, "Tesuto Taitoru", "テストタイトル", tags=["artist:kouda n"])
    _, ev = score_candidate(book, c)
    assert "names" not in ev


def test_language_prefers_chinese_version():
    book = BookInfo(["[Artist] Title [Chinese]"])
    jp = cand(1, "[Artist] Title", tags=["language:japanese", "artist:artist"])
    zh = cand(2, "[Artist] Title [Chinese]", tags=["language:chinese", "language:translated", "artist:artist"])
    en = cand(3, "[Artist] Title [English]", tags=["language:english", "language:translated", "artist:artist"])
    assert rank(book, [jp, en, zh])[0][0]["gid"] == 2


def test_page_count_decides_between_versions():
    book = BookInfo(["[Artist] Title"], pages=32)
    a = cand(1, "[Artist] Title", pages=32, tags=["artist:artist"])
    b = cand(2, "[Artist] Title", pages=120, tags=["artist:artist"])
    r = rank(book, [b, a])
    assert r[0][0]["gid"] == 1
    assert r[1][2]["pages"] < 0


def test_volume_number_mismatch():
    book = BookInfo(["[Artist] Great Story Vol. 2"])
    v3 = cand(1, "[Artist] Great Story Vol. 3", tags=["artist:artist"])
    v2 = cand(2, "[Artist] Great Story Vol. 2", tags=["artist:artist"])
    r = rank(book, [v3, v2])
    assert r[0][0]["gid"] == 2
    assert r[1][1] < 0.8


def test_ai_candidate_penalized_but_maid_is_not():
    book = BookInfo(["[Artist] Maid Days"])
    ai = cand(1, "[Artist] Maid Days [AI Generated]", tags=["other:ai generated", "artist:artist"])
    real = cand(2, "[Artist] Maid Days", tags=["artist:artist"])
    r = rank(book, [ai, real])
    assert r[0][0]["gid"] == 2
    assert "ai" not in r[0][2]
    assert r[1][2]["ai"] < 0


def test_prefix_of_longer_title_needs_review():
    # 书名只是候选标题的前缀（候选可能是合集）→ 不自动绑定
    book = BookInfo(["[Artist] Title Special"])
    s, _ = score_candidate(book, cand(1, "[Artist] Title Special Extended Collection", tags=["artist:artist"]))
    assert 0.55 <= s < 0.8


def test_one_sided_number():
    book = BookInfo(["[Artist] Summer Vacation"])
    s, ev = score_candidate(book, cand(1, "[Artist] Summer Vacation 2", tags=["artist:artist"]))
    assert ev["numbers"] < 0 and s < 0.8


def test_translated_title_fallback_to_review():
    book = BookInfo(["[poyeop] 迪希雅的育儿日记 [中国翻訳]"], pages=24)
    c = cand(1, "[poyeop] Dehya no Komori Nikki [Chinese]", "[poyeop] ディシアの子守り日記 [中国翻訳]",
             pages=24, tags=["artist:poyeop", "language:chinese"])
    s, ev = score_candidate(book, c)
    assert ev["fallback"] == "names+pages" and 0.55 <= s < 0.8


def test_translator_extra_pages_still_count_as_close():
    # 汉化版多了 6 页宣传页：仍算近似一致
    book = BookInfo(["[Artist] Title [中国翻訳]"], pages=30)
    _, ev = score_candidate(book, cand(1, "[Artist] Title", pages=24, tags=["artist:artist"]))
    assert ev["pages"] == 0.05


def test_pages_alone_never_auto_binds():
    book = BookInfo(["[Artist] 完全不同的中文书名"], pages=24)
    s, _ = score_candidate(book, cand(1, "[Artist] Something Else", pages=24, tags=["artist:artist"]))
    assert s < 0.8


# ---- 语言冲突封顶 / 按原始分排序 ----
_INC_BOOK = ["[黒ねこ赤リボン (神代竜)] 豊饒玲奈の矜持 [中国翻訳] [DL版]", "豊饒玲奈の矜持"]
_INC_EN = dict(title="[Kuroneko Akaribon (Kamisiro Ryu)] Houjou Reina no Kyouji [English] [DNTA] [Digital]",
               title_jpn="[黒ねこ赤リボン (神代竜)] 豊饒玲奈の矜持 [英訳] [DL版]", pages=50,
               tags=["language:english", "language:translated", "artist:kamisiro ryu"])
_INC_ZH = dict(title="[Kuroneko Akaribon (Kamisiro Ryu)] Houjou Reina no Kyouji [Chinese] [某汉化组] [Digital]",
               title_jpn="[黒ねこ赤リボン (神代竜)] 豊饒玲奈の矜持 [中国翻訳] [DL版]", pages=50,
               tags=["language:chinese", "language:translated", "artist:kamisiro ryu"])


def test_language_conflict_capped_below_auto_bind():
    book = BookInfo(_INC_BOOK, pages=50, language="chinese")
    s, ev = score_candidate(book, cand(1, **_INC_EN))
    assert ev["language"] < 0 and ev["language_cap"] == 0.75
    assert s < 0.8 and s == 0.75
    assert ev["raw"] > s  # 未截断原始分保留


def test_chinese_version_outranks_english_and_auto_binds():
    book = BookInfo(_INC_BOOK, pages=50, language="chinese")
    r = rank(book, [cand(1, **_INC_EN), cand(2, **_INC_ZH)])
    assert [x[0]["gid"] for x in r] == [2, 1]
    assert r[0][1] >= 0.8 and r[1][1] < 0.8
    assert r[0][2]["raw"] > r[1][2]["raw"]
    # 顺序无关
    assert rank(book, [cand(2, **_INC_ZH), cand(1, **_INC_EN)])[0][0]["gid"] == 2


def test_ai_mismatch_capped():
    book = BookInfo(["[Artist] Title"], pages=20)
    s, ev = score_candidate(book, cand(1, "[Artist] Title", tags=["artist:artist", "other:ai generated"]))
    assert ev["ai"] < 0 and ev["ai_cap"] == 0.75 and s <= 0.75


# ---- 兜底只对中文译名书 ----
def test_fallback_not_for_kana_titles():
    book = BookInfo(["[朽ちた犬小屋 (犬畜生)] 晴堕ち・睡 (アイドルマスター シンデレラガールズ) [暴碧汉化组]"], pages=26)
    for gid, t in enumerate(["[朽ちた犬小屋 (犬畜生)] 別の作品 [中国翻訳]",
                             "[朽ちた犬小屋 (犬畜生)] まったく違う本 (アイドルマスター シンデレラガールズ)"], 1):
        s, ev = score_candidate(book, cand(gid, "[Kuchita Inugoya (Inu Chikusho)] Other Work", t, pages=27,
                                           tags=["artist:inu chikusho", "group:kuchita inugoya"]))
        assert "fallback" not in ev and s < 0.55, (s, ev)


def test_fallback_fires_for_pure_chinese_title_tight_pages():
    book = BookInfo(["[poyeop] 迪希雅的育儿日记"], pages=20)
    s, ev = score_candidate(book, cand(1, "[poyeop] Dehya no Komori Nikki", "[poyeop] ディシアの子守り日記",
                                       pages=20, tags=["artist:poyeop"]))
    assert ev["fallback"] == "names+pages" and 0.55 <= s < 0.8


def test_fallback_not_for_chinese_title_loose_pages():
    book = BookInfo(["[poyeop] 迪希雅的育儿日记"], pages=20)
    s, ev = score_candidate(book, cand(1, "[poyeop] Dehya no Komori Nikki", "[poyeop] ディシアの子守り日記",
                                       pages=23, tags=["artist:poyeop"]))
    assert ev["pages"] == 0.05 and "fallback" not in ev and s < 0.55
