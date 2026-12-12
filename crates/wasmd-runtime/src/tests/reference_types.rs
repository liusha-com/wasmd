use super::*;
use wasmd_types::AbstractHeapType;

fn concrete(index: u32) -> ReferenceType {
    ReferenceType::new(true, HeapType::Concrete(TypeIndex::new(index)))
}

fn structure(field: ValueType) -> SubType {
    SubType::final_composite(CompositeType::Struct(vec![FieldType {
        storage_type: StorageType::Value(field),
        mutable: false,
    }]))
}

fn table(index: u32) -> TableType {
    TableType {
        limits: Limits::new(1, Some(1)).unwrap(),
        index_type: IndexType::I32,
        element_type: concrete(index),
    }
}

fn global(index: u32) -> GlobalType {
    GlobalType {
        value_type: ValueType::Reference(concrete(index)),
        mutability: Mutability::Constant,
    }
}

fn producer(store: &mut Store) -> Instance {
    let mut module = Module {
        types: vec![
            structure(I32),
            function_type(&[], &[ValueType::Reference(concrete(0))]),
        ],
        globals: vec![Global {
            global_type: global(0),
            initializer: vec![
                Instruction::I32Constant(17),
                Instruction::StructNew(TypeIndex::new(0)),
            ],
        }],
        tables: vec![table(0)],
        exports: vec![
            Export {
                name: "g".into(),
                description: ExportDescription::Global(GlobalIndex::new(0)),
            },
            Export {
                name: "t".into(),
                description: ExportDescription::Table(TableIndex::new(0)),
            },
        ],
        functions: vec![function(
            1,
            vec![
                Instruction::I32Constant(17),
                Instruction::StructNew(TypeIndex::new(0)),
            ],
        )],
        ..Module::default()
    };
    exported_function(&mut module, "new", 0);
    instantiate(module, store)
}

#[test]
fn gc_casts_and_calls_resolve_types_in_the_allocating_module() {
    let mut store = Store::default();
    let provider = producer(&mut store);
    let Some(Extern::Global(g)) = provider.export("g") else {
        panic!()
    };
    let values = [
        provider.invoke(&mut store, "new", &[]).unwrap().remove(0),
        g.get().unwrap(),
    ];
    let [Value::GcRef(Some(first)), Value::GcRef(Some(second))] = &values else {
        panic!("expected two GC references");
    };
    assert!(Arc::ptr_eq(&first.0.gc_type, &second.0.gc_type));
    drop(provider);
    let any = ValueType::Reference(ReferenceType::new(
        true,
        HeapType::Abstract(AbstractHeapType::Any),
    ));
    let mut module = Module {
        types: vec![
            structure(I64),
            structure(I32),
            function_type(&[any], &[I32, I32]),
            function_type(&[ValueType::Reference(concrete(1))], &[I32]),
            function_type(&[ValueType::Reference(concrete(0))], &[]),
        ],
        functions: vec![
            function(
                2,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::ReferenceTest(concrete(0)),
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::ReferenceTest(concrete(1)),
                ],
            ),
            function(
                3,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::StructGet {
                        type_index: TypeIndex::new(1),
                        field_index: 0,
                        signedness: None,
                    },
                ],
            ),
            function(4, vec![]),
        ],
        ..Module::default()
    };
    exported_function(&mut module, "test", 0);
    exported_function(&mut module, "read", 1);
    exported_function(&mut module, "wrong", 2);
    let consumer = instantiate(module, &mut store);
    for value in &values {
        let args = std::slice::from_ref(value);
        assert_eq!(
            consumer.invoke(&mut store, "test", args),
            Ok(vec![Value::I32(0), Value::I32(1)])
        );
        assert_eq!(
            consumer.invoke(&mut store, "read", args),
            Ok(vec![Value::I32(17)])
        );
        assert!(consumer.invoke(&mut store, "wrong", args).is_err());
    }
}

#[test]
fn table_and_global_imports_compare_canonical_types() {
    let mut store = Store::default();
    let provider = producer(&mut store);
    let mut linker = Linker::new();
    for name in ["g", "t"] {
        linker.define("m", name, provider.export(name).unwrap());
    }
    for index in [0, 1] {
        for (name, description) in [
            ("g", ImportDescription::Global(global(index))),
            ("t", ImportDescription::Table(table(index))),
        ] {
            let module = Module {
                types: vec![structure(I64), structure(I32)],
                imports: vec![Import {
                    module: "m".into(),
                    name: name.into(),
                    description,
                }],
                ..Module::default()
            };
            let validated = ValidatedModule::new(module).unwrap();
            assert_eq!(
                Instance::instantiate(validated, &linker, &mut store).is_ok(),
                index == 1,
                "{name} at {index}"
            );
        }
    }
}

#[test]
fn gc_initializers_accept_instances_of_declared_subtypes() {
    let mut parent = structure(I32);
    parent.final_type = false;
    let mut child = structure(I32);
    child.supertypes.push(TypeIndex::new(0));
    let initializer = vec![
        Instruction::I32Constant(42),
        Instruction::StructNew(TypeIndex::new(1)),
    ];
    let module = Module {
        types: vec![parent, child],
        globals: vec![Global {
            global_type: global(0),
            initializer: initializer.clone(),
        }],
        tables: vec![table(0)],
        table_initializers: vec![Some(initializer)],
        exports: vec![Export {
            name: "t".into(),
            description: ExportDescription::Table(TableIndex::new(0)),
        }],
        ..Module::default()
    };
    let mut store = Store::default();
    let provider = instantiate(module, &mut store);
    let Some(Extern::Table(t)) = provider.export("t") else {
        panic!("expected table export");
    };
    let Value::GcRef(Some(reference)) = t.get(0).unwrap() else {
        panic!("missing struct initializer");
    };
    assert_eq!(reference.type_index(), TypeIndex::new(1));
}

#[test]
fn vector_array_data_uses_byte_offsets_and_element_counts() {
    let type_index = TypeIndex::new(0);
    let data = wasmd_types::DataIndex::new(0);
    let mut module = Module {
        types: vec![
            SubType::final_composite(CompositeType::Array(FieldType {
                storage_type: StorageType::Value(V128),
                mutable: true,
            })),
            function_type(&[I32], &[V128]),
        ],
        data: vec![DataSegment {
            bytes: (0..33).collect(),
            mode: DataMode::Passive,
        }],
        data_count: Some(1),
        functions: vec![function(
            1,
            vec![
                Instruction::LocalGet(LocalIndex::new(0)),
                Instruction::I32Constant(2),
                Instruction::ArrayNewData { type_index, data },
                Instruction::I32Constant(1),
                Instruction::ArrayGet {
                    type_index,
                    signedness: None,
                },
            ],
        )],
        ..Module::default()
    };
    exported_function(&mut module, "read", 0);
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);
    let expected = std::array::from_fn(|i| u8::try_from(i + 17).unwrap());
    assert_eq!(
        instance.invoke(&mut store, "read", &[Value::I32(1)]),
        Ok(vec![Value::V128(expected)])
    );
    assert_eq!(
        instance.invoke(&mut store, "read", &[Value::I32(2)]),
        Err(Trap::MemoryOutOfBounds)
    );
}
