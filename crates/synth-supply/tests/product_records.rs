// SPDX-License-Identifier: Apache-2.0

//! `ProductRecords` against stand-ins for LCSC's product API and JLC's
//! catalogue.

use std::sync::Arc;

use synth_registry::LcscLookup;
use synth_supply::ProductRecords;
use wiremock::matchers::{body_partial_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn record(code: &str, model: &str, package: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "code": 200,
        "msg": null,
        "result": {
            "productCode": code,
            "productModel": model,
            "brandNameEn": "Kyocera AVX",
            "encapStandard": package,
            "productNameEn": "CAP TANT 47uF ±10% 16V CASE-D-7343",
        }
    }))
}

fn empty_record() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_json(serde_json::json!({"code": 200, "msg": null, "result": null, "ok": true}))
}

fn catalogue(entries: &serde_json::Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "code": 200,
        "data": {"componentPageInfo": {"list": entries}},
    }))
}

fn records(dir: &tempfile::TempDir, server: &MockServer) -> Arc<ProductRecords> {
    Arc::new(ProductRecords::new(
        dir.path().to_path_buf(),
        format!("{}/detail", server.uri()),
        format!("{}/catalogue", server.uri()),
    ))
}

/// The blocking lookup runs its own thread, so it is called off the test's
/// runtime, as the CLI calls it.
async fn lookup(records: &Arc<ProductRecords>, code: &str) -> Result<LcscLookup, String> {
    let (records, code) = (records.clone(), code.to_string());
    tokio::task::spawn_blocking(move || records.lookup(&code))
        .await
        .unwrap()
}

#[tokio::test]
async fn a_record_is_read_and_kept_so_lcsc_is_asked_once() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/detail"))
        .and(query_param("productCode", "C7227"))
        .respond_with(record("C7227", "TAJD476K016RNJ", "CASE-D-7343-31(mm)"))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let records = records(&dir, &server);
    for _ in 0..2 {
        let Ok(LcscLookup::Found(found)) = lookup(&records, "C7227").await else {
            panic!("a record");
        };
        assert_eq!(found.mpn, "TAJD476K016RNJ");
        assert_eq!(found.maker, "Kyocera AVX");
        assert_eq!(found.package, "CASE-D-7343-31(mm)");
    }
    // Another process reads the kept record too.
    let again = Arc::new(ProductRecords::new(
        dir.path().to_path_buf(),
        "http://127.0.0.1:9/detail",
        "http://127.0.0.1:9/catalogue",
    ));
    assert!(matches!(
        lookup(&again, "C7227").await,
        Ok(LcscLookup::Found(_))
    ));
}

/// A number neither LCSC nor JLC has is no part; that is an answer, and it is
/// kept like one.
#[tokio::test]
async fn a_number_neither_has_is_no_such_part() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/detail"))
        .respond_with(empty_record())
        .expect(1)
        .mount(&server)
        .await;
    // JLC's search matches on text, so it may list other parts; only an entry
    // with the very number counts.
    Mock::given(method("POST"))
        .and(path("/catalogue"))
        .respond_with(catalogue(
            &serde_json::json!([{"componentCode": "C36741675", "componentModelEn": "X"}]),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let records = records(&dir, &server);
    assert_eq!(lookup(&records, "C20505").await, Ok(LcscLookup::NoSuchPart));
    assert_eq!(lookup(&records, "C20505").await, Ok(LcscLookup::NoSuchPart));
}

/// LCSC's record is empty for some numbers JLC still sells: those are read
/// from JLC's catalogue, not called made up.
#[tokio::test]
async fn a_number_only_jlc_lists_is_read_from_its_catalogue() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/detail"))
        .respond_with(empty_record())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/catalogue"))
        .and(body_partial_json(serde_json::json!({"keyword": "C18921"})))
        .respond_with(catalogue(&serde_json::json!([{
            "componentCode": "C18921",
            "componentModelEn": "MP2307DN-LF-Z",
            "componentBrandEn": "Monolithic Power Systems",
            "componentSpecificationEn": "SOIC-8N-EP-150mil",
            "componentTypeEn": "DC-DC Converters",
        }])))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let records = records(&dir, &server);
    let Ok(LcscLookup::Found(found)) = lookup(&records, "C18921").await else {
        panic!("a record");
    };
    assert_eq!(found.mpn, "MP2307DN-LF-Z");
    assert_eq!(found.maker, "Monolithic Power Systems");
    assert_eq!(found.package, "SOIC-8N-EP-150mil");
    assert_eq!(found.title, "DC-DC Converters");
}

/// An error page or an unreachable LCSC is not an answer: nothing is kept.
#[tokio::test]
async fn lcsc_failing_to_answer_is_an_error_and_is_not_kept() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/detail"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let records = records(&dir, &server);
    let why = lookup(&records, "C7227").await.unwrap_err();
    assert!(why.contains("503"), "{why}");
    assert!(!dir.path().join("C7227.json").exists());
}
