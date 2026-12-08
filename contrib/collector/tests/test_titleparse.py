from app.titleparse import has_ai_marker, parse_title


def test_full_doujin_convention():
    p = parse_title("(C102) [しあわせ甘味料 (幸田ん)] ヒミツのお茶会 (原神) [中国翻訳] [DL版]")
    assert p.event == "C102"
    assert p.groups == ["しあわせ甘味料"]
    assert p.artists == ["幸田ん"]
    assert p.titles == ["ヒミツのお茶会"]
    assert p.parody == "原神"
    assert p.language == "chinese"
    assert "digital" in p.flags


def test_translator_group_implies_chinese():
    p = parse_title("[Artist] Some Title (Blue Archive) [某某汉化组]")
    assert p.artists == ["Artist"]
    assert p.titles == ["Some Title"]
    assert p.parody == "Blue Archive"
    assert p.language == "chinese"
    assert p.translators == ["某某汉化组"]


def test_fullwidth_brackets_and_pipe_titles():
    p = parse_title("［Circle （Name）］ 日本語タイトル | English Title ［English］")
    assert p.groups == ["Circle"]
    assert p.artists == ["Name"]
    assert p.titles == ["日本語タイトル", "English Title"]
    assert p.language == "english"


def test_plain_title_untouched():
    p = parse_title("ONE PIECE 第1巻")
    assert p.titles == ["ONE PIECE 第1巻"]
    assert p.names == []


def test_file_extension_stripped():
    assert parse_title("[A] Title.cbz").titles == ["Title"]


def test_ai_marker_is_strict():
    assert has_ai_marker("[AI Generated] foo")
    assert has_ai_marker("xxx [AI生成]")
    assert has_ai_marker("foo (AI)")
    # v1 的子串判断会把这些都当成 AI
    assert not has_ai_marker("Maid Cafe")
    assert not has_ai_marker("Hoshino Ai no Himitsu")
    assert not has_ai_marker("Fantasia")
