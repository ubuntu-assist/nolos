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
