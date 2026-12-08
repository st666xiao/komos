use komga_legado::parser::js::{eval_js, with_source};
use komga_legado::BookSource;
use serde_json::json;

#[test]
fn java_dependencies_exist_during_library_initialization_and_stay_stable() {
    let source = BookSource {
        book_source_url: "https://java-library.test".into(),
        js_lib: Some("var JB=Packages.java.math.BigInteger; var MASK=new JB('18446744073709551615'); var EMPTY=new Packages.java.lang.String('').getBytes(); function mask(v){return new JB(v).and(MASK).toString(16)}".into()),
        ..Default::default()
    };
    for _ in 0..2 {
        let result = with_source(&source, || eval_js("JSON.stringify([mask('-1'), new Packages.java.math.BigInteger('1') instanceof JB, Packages.java.util.Arrays.copyOf(EMPTY,3)])", "", "")).unwrap();
        assert_eq!(result, r#"["ffffffffffffffff",true,[0,0,0]]"#);
    }
}

#[test]
fn java_bytes_digest_cipher_and_streams_match_known_values() {
    let result = eval_js(r#"
        const J=Packages.java, C=Packages.javax.crypto;
        const key=new J.lang.String('0123456789abcdef01234567').getBytes('UTF-8');
        const cipher=C.Cipher.getInstance('AES/ECB/PKCS5Padding');
        cipher.init(1,new C.spec.SecretKeySpec(key,'AES'));
        const encrypted=cipher.doFinal(new J.lang.String('abc').getBytes());
        const digest=J.security.MessageDigest.getInstance('SHA-256').digest(new J.lang.String('abc').getBytes());
        function hex(bytes){return bytes.map(function(b){return ('0'+(b&255).toString(16)).slice(-2)}).join('')}
        JSON.stringify([hex(encrypted),hex(digest),String(new J.lang.String([-42,-48,-50,-60],'GBK'))]);
    "#, "", "").unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        json!([
            "377f35478afd40126bdcb4d5f9be9ee6",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "中文"
        ])
    );
    // A second evaluation may declare the same lexical names.
    assert_eq!(
        eval_js(
            "const J=Packages.java; String(new J.lang.String('继续'))",
            "",
            ""
        )
        .unwrap(),
        "继续"
    );
    let gz = [
        31, 139, 8, 0, 0, 0, 0, 0, 2, 3, 203, 72, 205, 201, 201, 7, 0, 134, 166, 16, 54, 5, 0, 0, 0,
    ];
    let code = format!(
        r#"var J=Packages.java; var stream=new J.util.zip.GZIPInputStream(new J.io.ByteArrayInputStream({})); var out=new J.io.ByteArrayOutputStream(); var b=[0,0]; var n; while((n=stream.read(b))>0) out.write(b,0,n); String(new J.lang.String(out.toByteArray(),'UTF-8'))"#,
        json!(gz)
    );
    assert_eq!(eval_js(&code, "", "").unwrap(), "hello");
}

#[test]
#[ignore = "需迁移旧会话、缓存或本地伪站"]
fn script_and_native_requests_share_cookies_and_response_decoding() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_runtime_compat.rs");
}

#[test]
#[ignore = "需迁移旧会话、缓存或本地伪站"]
fn data_urls_obey_binary_response_options() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_runtime_compat.rs");
}

#[test]
#[ignore = "需迁移旧会话、缓存或本地伪站"]
fn keyword_and_page_are_bound_in_background_search_parsing() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_runtime_compat.rs");
}

#[test]
#[ignore = "需迁移旧会话、缓存或本地伪站"]
fn offline_cache_keeps_libraries_required_to_decode_chapters() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_runtime_compat.rs");
}

#[test]
#[ignore = "需迁移旧会话、缓存或本地伪站"]
fn script_requests_observe_the_source_request_interval() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_runtime_compat.rs");
}

#[test]
#[ignore = "需迁移旧会话、缓存或本地伪站"]
fn empty_search_does_not_invalidate_a_cookie_or_change_the_saved_session() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_runtime_compat.rs");
}

#[test]
#[ignore = "需迁移旧会话、缓存或本地伪站"]
fn login_form_actions_update_fields_and_persist_source_state() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_runtime_compat.rs");
}
