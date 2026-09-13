//! No SDK, network or global registration required to verify the optional bridges.
#![cfg(any(feature = "tracing", feature = "opentelemetry"))]
use std::sync::{Arc, Mutex};
use wasmd::{ObservedArtifact, ObservedOperation};
use wasmd_observability::{METRIC_DEFINITIONS, Metrics};

fn observed() -> Metrics {
    let metrics = Metrics::new(10);
    metrics
        .observer()
        .observe(ObservedOperation::Call, ObservedArtifact::Core, || {
            Ok::<_, ()>(())
        })
        .unwrap();
    metrics
}

#[cfg(feature = "opentelemetry")]
mod otel {
    use super::*;
    use opentelemetry::{
        KeyValue,
        metrics::{Gauge, InstrumentBuilder, InstrumentProvider, Meter, SyncInstrument},
    };
    type Point = (String, u64, Vec<KeyValue>);
    #[derive(Default)]
    struct Recording {
        instruments: Mutex<Vec<(String, String)>>,
        points: Arc<Mutex<Vec<Point>>>,
    }
    struct Instrument {
        name: String,
        points: Arc<Mutex<Vec<Point>>>,
    }
    impl SyncInstrument<u64> for Instrument {
        fn measure(&self, value: u64, attributes: &[KeyValue]) {
            self.points
                .lock()
                .unwrap()
                .push((self.name.clone(), value, attributes.to_vec()));
        }
    }
    impl InstrumentProvider for Recording {
        fn u64_gauge(&self, builder: InstrumentBuilder<'_, Gauge<u64>>) -> Gauge<u64> {
            self.instruments
                .lock()
                .unwrap()
                .push((builder.name.to_string(), builder.unit.unwrap().to_string()));
            Gauge::new(Arc::new(Instrument {
                name: builder.name.to_string(),
                points: self.points.clone(),
            }))
        }
    }
    #[test]
    fn fixed_gauges_publish_exact_snapshot_values_without_double_addition() {
        let recording = Arc::new(Recording::default());
        let meter = Meter::new(recording.clone());
        let exporter = wasmd_observability::OpenTelemetryExporter::new(&meter);
        assert_eq!(
            *recording.instruments.lock().unwrap(),
            METRIC_DEFINITIONS
                .iter()
                .map(|d| (d.name.to_owned(), d.unit.to_owned()))
                .collect::<Vec<_>>()
        );
        let metrics = observed();
        assert!(recording.points.lock().unwrap().is_empty()); // no export on guest path
        let snapshot = metrics.snapshot();
        let mut expected = Vec::new();
        snapshot.visit(|p| {
            expected.push((
                METRIC_DEFINITIONS[p.metric].name.to_owned(),
                p.value,
                vec![
                    KeyValue::new("operation", p.operation),
                    KeyValue::new("artifact", p.artifact),
                    KeyValue::new("outcome", p.outcome),
                    KeyValue::new("le", p.le),
                    KeyValue::new("reason", p.reason),
                ],
            ));
        });
        exporter.publish(&snapshot);
        exporter.publish(&snapshot);
        let actual = recording.points.lock().unwrap();
        assert_eq!(actual.len(), expected.len() * 2);
        assert_eq!(actual[..expected.len()], expected);
        assert_eq!(actual[expected.len()..], expected);
        assert_eq!(metrics.snapshot().delivery.attempted, 1);
    }
}

#[cfg(feature = "tracing")]
mod trace {
    use super::*;
    use std::collections::BTreeMap;
    use tracing::{
        Event, Metadata, Subscriber,
        field::{Field, Visit},
        span::{Attributes, Id, Record},
    };
    #[derive(Clone, Default)]
    struct Recording(Arc<Mutex<Vec<BTreeMap<String, String>>>>);
    #[derive(Default)]
    struct Fields(BTreeMap<String, String>);
    impl Visit for Fields {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.insert(field.name().to_owned(), format!("{value:?}"));
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.insert(field.name().to_owned(), value.to_owned());
        }
        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.insert(field.name().to_owned(), value.to_string());
        }
    }
    impl Subscriber for Recording {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            metadata.target() == "wasmd_observability"
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            panic!("snapshot bridge must not create spans")
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            let mut fields = Fields::default();
            event.record(&mut fields);
            self.0.lock().unwrap().push(fields.0);
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }
    #[test]
    fn tracing_logs_fixed_snapshot_fields_only_when_explicitly_requested() {
        let recording = Recording::default();
        tracing::subscriber::with_default(recording.clone(), || {
            let metrics = observed();
            assert!(recording.0.lock().unwrap().is_empty());
            let snapshot = metrics.snapshot();
            snapshot.emit_tracing();
            let mut expected = Vec::new();
            snapshot.visit(|p| {
                expected.push(BTreeMap::from([
                    (
                        "metric".to_owned(),
                        METRIC_DEFINITIONS[p.metric].name.to_owned(),
                    ),
                    (
                        "unit".to_owned(),
                        METRIC_DEFINITIONS[p.metric].unit.to_owned(),
                    ),
                    ("operation".to_owned(), p.operation.to_owned()),
                    ("artifact".to_owned(), p.artifact.to_owned()),
                    ("outcome".to_owned(), p.outcome.to_owned()),
                    ("le".to_owned(), p.le.to_owned()),
                    ("reason".to_owned(), p.reason.to_owned()),
                    ("value".to_owned(), p.value.to_string()),
                    ("message".to_owned(), "wasmd snapshot".to_owned()),
                ]));
            });
            assert_eq!(*recording.0.lock().unwrap(), expected);
        });
    }
}
