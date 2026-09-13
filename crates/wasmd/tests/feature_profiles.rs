//! Per-proposal executable fixtures and disabled-profile regression tests.

use wasmd::{Config, Engine, ErrorKind, Linker, WasmFeature, WasmFeatures};

struct FeatureCase {
    feature: WasmFeature,
    source: &'static str,
    required: &'static [WasmFeature],
}

const CASES: &[FeatureCase] = &[
    FeatureCase {
        feature: WasmFeature::SignExtension,
        source: include_str!("features/sign-extension.wat"),
        required: &[WasmFeature::SignExtension],
    },
    FeatureCase {
        feature: WasmFeature::SaturatingFloatToInt,
        source: include_str!("features/saturating-float-to-int.wat"),
        required: &[WasmFeature::SaturatingFloatToInt],
    },
    FeatureCase {
        feature: WasmFeature::BulkMemory,
        source: include_str!("features/bulk-memory.wat"),
        required: &[WasmFeature::BulkMemory],
    },
    FeatureCase {
        feature: WasmFeature::MultiValue,
        source: include_str!("features/multi-value.wat"),
        required: &[WasmFeature::MultiValue],
    },
    FeatureCase {
        feature: WasmFeature::ReferenceTypes,
        source: include_str!("features/reference-types.wat"),
        required: &[WasmFeature::ReferenceTypes],
    },
    FeatureCase {
        feature: WasmFeature::Simd,
        source: include_str!("features/simd.wat"),
        required: &[WasmFeature::Simd],
    },
    FeatureCase {
        feature: WasmFeature::RelaxedSimd,
        source: include_str!("features/relaxed-simd.wat"),
        required: &[WasmFeature::Simd, WasmFeature::RelaxedSimd],
    },
    FeatureCase {
        feature: WasmFeature::ExtendedConst,
        source: include_str!("features/extended-const.wat"),
        required: &[WasmFeature::ExtendedConst],
    },
    FeatureCase {
        feature: WasmFeature::MultiMemory,
        source: include_str!("features/multi-memory.wat"),
        required: &[WasmFeature::MultiMemory],
    },
    FeatureCase {
        feature: WasmFeature::Memory64,
        source: include_str!("features/memory64.wat"),
        required: &[WasmFeature::Memory64],
    },
    FeatureCase {
        feature: WasmFeature::TailCall,
        source: include_str!("features/tail-call.wat"),
        required: &[WasmFeature::TailCall],
    },
    FeatureCase {
        feature: WasmFeature::Exceptions,
        source: include_str!("features/exceptions.wat"),
        required: &[WasmFeature::Exceptions],
    },
    FeatureCase {
        feature: WasmFeature::FunctionReferences,
        source: include_str!("features/function-references.wat"),
        required: &[WasmFeature::ReferenceTypes, WasmFeature::FunctionReferences],
    },
    FeatureCase {
        feature: WasmFeature::Gc,
        source: include_str!("features/gc.wat"),
        required: &[WasmFeature::Gc],
    },
];

fn assert_feature_case(case: &FeatureCase) {
    let default_engine = Engine::default();
    let module = default_engine
        .compile_text(case.source)
        .unwrap_or_else(|error| {
            panic!("{} positive fixture failed: {error}", case.feature.as_str())
        });
    assert_eq!(
        module.required_features().iter().collect::<Vec<_>>(),
        case.required,
        "{} required feature set",
        case.feature.as_str()
    );
    let mut store = default_engine.new_store();
    let instance = default_engine
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap_or_else(|error| {
            panic!(
                "{} positive fixture did not instantiate: {error}",
                case.feature.as_str()
            )
        });
    assert_eq!(
        instance.invoke(&mut store, "probe", &[]),
        Ok(Vec::new()),
        "{} probe execution",
        case.feature.as_str()
    );

    let restricted = WasmFeatures::CORE_3.without(case.feature);
    let restricted_engine = Engine::new(&Config::new().with_wasm_features(restricted));
    let error = restricted_engine
        .compile_text(case.source)
        .expect_err("disabled feature must reject its fixture");
    assert!(
        matches!(error.kind(), ErrorKind::Decode | ErrorKind::Validation),
        "{} returned {:?}",
        case.feature.as_str(),
        error.kind()
    );
    assert!(
        error.message().contains(case.feature.as_str()),
        "{} diagnostic was: {}",
        case.feature.as_str(),
        error.message()
    );
}

macro_rules! feature_case {
    ($name:ident, $index:expr) => {
        #[test]
        fn $name() {
            assert_feature_case(&CASES[$index]);
        }
    };
}

feature_case!(sign_extension, 0);
feature_case!(saturating_float_to_int, 1);
feature_case!(bulk_memory, 2);
feature_case!(multi_value, 3);
feature_case!(reference_types, 4);
feature_case!(simd, 5);
feature_case!(relaxed_simd, 6);
feature_case!(extended_const, 7);
feature_case!(multi_memory, 8);
feature_case!(memory64, 9);
feature_case!(tail_call, 10);
feature_case!(exceptions, 11);
feature_case!(function_references, 12);
feature_case!(gc, 13);

#[test]
fn fixture_table_covers_every_default_feature_once() {
    assert_eq!(CASES.len(), WasmFeatures::CORE_3.iter().count());
    assert!(
        CASES
            .iter()
            .zip(WasmFeatures::CORE_3.iter())
            .all(|(case, feature)| case.feature == feature)
    );
}
