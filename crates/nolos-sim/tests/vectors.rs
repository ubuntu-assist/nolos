//! The bytes of an `IdemKey` (ADR-0050 decision 3): `tests/vectors/idemkey.json`, which the
//! TypeScript runtime writes and checks too (`runtime/ts/test/idemkey-vectors.test.ts`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;

use nolos_sim::json::{parse, Json};
use nolos_sim::{idem_derive, idem_from, Amount, Value};

mod common;
use common::root;

/// The simulator's value for a typed input of the file.
fn value(t: &Json) -> Value {
    let Json::Obj(m) = t else {
        panic!("a typed value is an object: {t:?}")
    };
    let (kind, v) = &m[0];
    match kind.as_str() {
        "int" => Value::Int(v.as_str().unwrap().parse().unwrap()),
        "str" => Value::Str(v.as_str().unwrap().to_owned()),
        "bool" => Value::Bool(*v == Json::Bool(true)),
        "unit" => Value::Unit,
        "amount" => {
            let n = |k: &str| v.get(k).unwrap();
            let scale = match n("scale") {
                Json::Num(s) => s.parse().unwrap(),
                other => panic!("{other:?}"),
            };
            Value::Amount(
                Amount::of(
                    n("minor").as_str().unwrap().parse().unwrap(),
                    n("currency").as_str().unwrap(),
                    scale,
                )
                .unwrap(),
            )
        }
        "wallet" => Value::Wallet(v.as_str().unwrap().to_owned()),
        "list" => Value::List(v.as_arr().unwrap().iter().map(value).collect()),
        "record" => {
            let Json::Obj(fields) = v else { panic!() };
            Value::Record(
                "R".into(),
                fields.iter().map(|(k, x)| (k.clone(), value(x))).collect(),
            )
        }
        "enum" => Value::Enum(
            v.get("tag").unwrap().as_str().unwrap().to_owned(),
            v.get("payload")
                .unwrap()
                .as_arr()
                .unwrap()
                .iter()
                .map(value)
                .collect(),
        ),
        other => panic!("no typed kind `{other}`"),
    }
}

#[test]
fn idem_keys_match_the_shared_vectors() {
    let text = fs::read_to_string(root().join("tests/vectors/idemkey.json")).unwrap();
    let file = parse(&text).unwrap();
    let vectors = file.get("vectors").unwrap().as_arr().unwrap();
    assert!(vectors.len() > 10);
    let mut wrong = Vec::new();
    for v in vectors {
        let name = v.get("name").unwrap().as_str().unwrap();
        let x = value(v.get("value").unwrap());
        let base = v.get("base").unwrap().as_str().unwrap();
        let from = idem_from(&x);
        let derive = idem_derive(base, &x);
        if from != v.get("from").unwrap().as_str().unwrap() {
            wrong.push(format!(
                "{name}: from {from}, want {}",
                v.get("from").unwrap().as_str().unwrap()
            ));
        }
        if derive != v.get("derive").unwrap().as_str().unwrap() {
            wrong.push(format!("{name}: derive {derive}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// ADR-0072 decision 1: the request id a `key_format = uuid_v4` rail sees, as the runtime's
/// `referenceId` computes it (`tests/vectors/reference_id.json`).
#[test]
fn reference_ids_match_the_shared_vectors() {
    let text = fs::read_to_string(root().join("tests/vectors/reference_id.json")).unwrap();
    let file = parse(&text).unwrap();
    let vectors = file.get("vectors").unwrap().as_arr().unwrap();
    assert!(vectors.len() >= 5);
    for v in vectors {
        let name = v.get("name").unwrap().as_str().unwrap();
        let key = v.get("key").unwrap().as_str().unwrap();
        let want = v.get("referenceId").unwrap().as_str().unwrap();
        let got = nolos_rails::reference_id(key);
        assert_eq!(got, want, "{name}");
        // A UUID v4: version nibble 4, variant 10.
        let b = got.as_bytes();
        assert_eq!(
            (got.len(), b[14], b[8], b[13]),
            (36, b'4', b'-', b'-'),
            "{name}"
        );
        assert!(matches!(b[19], b'8' | b'9' | b'a' | b'b'), "{name}");
    }
}
