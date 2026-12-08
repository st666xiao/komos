#[test]
#[ignore = "需旧跳过 TLS 证书校验策略"]
fn source_client_accepts_self_signed_certificate() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_tls_policy.rs");
}

#[test]
#[ignore = "需旧跳过 TLS 证书校验策略"]
fn strict_client_rejects_the_same_self_signed_server() {
    panic!("原用例见 third_party/hadc188-reader/tests/source_tls_policy.rs");
}
