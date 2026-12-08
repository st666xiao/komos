use encoding_rs::{BIG5, GB18030};
use komga_legado::txt::{default_txt_rules, read_txt_chapter, split_txt};

fn sample_text_with_headings() -> String {
    [
        "楔子\r\n这是楔子里的几句话。\r\n",
        "第一卷 山海起\r\n",
        "第1章 初入江湖\r\n少年背剑出门。\r\n风吹草动。\r\n",
        "第二章 夜雨\r\n雨夜客栈，灯火微明。\r\n",
        "【第三章 破晓】\r\n天亮了。\r\n",
    ]
    .concat()
}

#[test]
fn detects_encodings_and_reads_chapters_by_byte_offsets() {
    let rules = default_txt_rules();
    assert!(!rules.is_empty());

    let text = sample_text_with_headings();

    // 1. UTF-8 (无 BOM & 带 BOM)
    let utf8_res = split_txt(text.as_bytes(), &rules).expect("utf8 split");
    assert_eq!(utf8_res.encoding, "UTF-8");
    assert!(utf8_res.chapters.len() >= 4);
    let ch1 = utf8_res
        .chapters
        .iter()
        .find(|c| c.title.contains("初入江湖"))
        .expect("ch1");
    assert_eq!(
        read_txt_chapter(text.as_bytes(), &utf8_res.encoding, ch1).unwrap(),
        "少年背剑出门。\r\n风吹草动。"
    );

    let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
    utf8_bom.extend_from_slice(text.as_bytes());
    let utf8_bom_res = split_txt(&utf8_bom, &rules).expect("utf8 bom split");
    assert_eq!(utf8_bom_res.encoding, "UTF-8");
    assert_eq!(utf8_bom_res.chapters.len(), utf8_res.chapters.len());

    // 2. GBK / GB18030
    let (gbk_cow, _, unmapped) = GB18030.encode(&text);
    assert!(!unmapped);
    let gbk_bytes = gbk_cow.into_owned();
    let gbk_res = split_txt(&gbk_bytes, &rules).expect("gbk split");
    assert!(
        gbk_res.encoding == "GB18030" || gbk_res.encoding == "GBK",
        "unexpected encoding {}",
        gbk_res.encoding
    );
    let gbk_ch2 = gbk_res
        .chapters
        .iter()
        .find(|c| c.title.contains("夜雨"))
        .expect("gbk ch2");
    assert_eq!(
        read_txt_chapter(&gbk_bytes, &gbk_res.encoding, gbk_ch2).unwrap(),
        "雨夜客栈，灯火微明。"
    );

    // 3. Big5 (合成繁体样本)
    let trad = "序言\n這是一段繁體中文測試文本。\n第一章 繁體開端\n風雲際會，群雄並起。\n第二章 劍氣長存\n月明星稀，烏鵲南飛。\n";
    let (big5_cow, _, unmapped_big5) = BIG5.encode(trad);
    assert!(!unmapped_big5);
    let big5_bytes = big5_cow.into_owned();
    let big5_res = split_txt(&big5_bytes, &rules).expect("big5 split");
    assert_eq!(big5_res.encoding, "Big5");
    let big5_ch1 = big5_res
        .chapters
        .iter()
        .find(|c| c.title.contains("繁體開端"))
        .expect("big5 ch1");
    assert_eq!(
        read_txt_chapter(&big5_bytes, &big5_res.encoding, big5_ch1).unwrap(),
        "風雲際會，群雄並起。"
    );

    // 4. UTF-16LE 带 BOM
    let mut utf16le = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    let u16_res = split_txt(&utf16le, &rules).expect("utf16le split");
    assert_eq!(u16_res.encoding, "UTF-16LE");
    let u16_ch3 = u16_res
        .chapters
        .iter()
        .find(|c| c.title.contains("破晓"))
        .expect("u16 ch3");
    assert_eq!(
        read_txt_chapter(&utf16le, &u16_res.encoding, u16_ch3).unwrap(),
        "天亮了。"
    );
}

#[test]
fn splits_headingless_and_oversized_chapters_cleanly() {
    let rules = default_txt_rules();

    // 无章节标题短文本
    let plain = "第一段没有标题的合成文本。\n第二段依然没有章节标题。\n";
    let plain_res = split_txt(plain.as_bytes(), &rules).expect("headingless");
    assert_eq!(plain_res.chapters.len(), 1);
    assert_eq!(plain_res.chapters[0].title, "正文");
    assert_eq!(
        read_txt_chapter(
            plain.as_bytes(),
            &plain_res.encoding,
            &plain_res.chapters[0]
        )
        .unwrap(),
        plain.trim_end_matches('\n')
    );

    // 超长章节（约 180 KiB）应当被拆成多个连续分片，且拼接后不丢字
    let mut huge = String::from("第一章 漫长旅途\n");
    let line = "这是一段用于测试超长章节自动切分的合成中文句子，不包含任何真实作品内容。\n";
    for _ in 0..2000 {
        huge.push_str(line);
    }
    let huge_res = split_txt(huge.as_bytes(), &rules).expect("oversized");
    assert!(
        huge_res.chapters.len() > 1,
        "oversized chapter should be split, got {} chapters",
        huge_res.chapters.len()
    );
    let mut reassembled = String::new();
    for (idx, ch) in huge_res.chapters.iter().enumerate() {
        assert_eq!(ch.index, idx);
        assert!(ch.byte_end > ch.byte_start);
        let piece = read_txt_chapter(huge.as_bytes(), &huge_res.encoding, ch).unwrap();
        if !reassembled.is_empty() {
            reassembled.push('\n');
        }
        reassembled.push_str(&piece);
    }
    assert_eq!(reassembled.matches("合成中文句子").count(), 2000);
}
