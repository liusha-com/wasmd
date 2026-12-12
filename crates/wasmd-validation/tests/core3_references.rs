//! Core 3.0 §3.2–3.4 reference matching, including stack-polymorphic code.
use wasmd_types::{
    AbstractHeapType as Heap, BlockType, CompositeType, DataMode, DataSegment, FieldType, Function,
    FunctionType, Global, GlobalType, HeapType, Instruction as Op, Module, Mutability, NumberType,
    ReferenceType, SimpleOpcode, StorageType, SubType, TypeIndex, ValueType, VectorType,
};
use wasmd_validation::{ValidationErrorKind, validate_module};

const I32: ValueType = ValueType::Number(NumberType::I32);

fn reference(heap: Heap, nullable: bool) -> ValueType {
    ValueType::Reference(ReferenceType::new(nullable, HeapType::Abstract(heap)))
}

fn function(results: Vec<ValueType>, body: Vec<Op>) -> Module {
    Module {
        types: vec![
            FunctionType {
                parameters: Vec::new(),
                results,
            }
            .into(),
        ],
        functions: vec![Function {
            type_index: TypeIndex::new(0),
            locals: Vec::new(),
            body,
        }],
        ..Module::default()
    }
}

fn aggregate(composite_type: CompositeType) -> SubType {
    SubType {
        composite_type,
        final_type: false,
        supertypes: Vec::new(),
    }
}

#[test]
fn one_declared_parent_even_when_two_parents_match() {
    let ty = aggregate(CompositeType::Struct(Vec::new()));
    let mut module = Module {
        types: vec![ty.clone(), ty.clone(), ty],
        ..Module::default()
    };
    module.types[2].supertypes = vec![TypeIndex::new(0), TypeIndex::new(1)];
    assert_eq!(
        validate_module(&module).unwrap_err().kind(),
        &ValidationErrorKind::InvalidSubtype
    );
}

#[test]
fn mutable_fields_match_equivalent_definitions_but_not_strict_subtypes() {
    let empty = aggregate(CompositeType::Struct(Vec::new()));
    let array = |index| {
        aggregate(CompositeType::Array(FieldType {
            storage_type: StorageType::Value(ValueType::Reference(ReferenceType::new(
                true,
                HeapType::Concrete(TypeIndex::new(index)),
            ))),
            mutable: true,
        }))
    };
    let mut module = Module {
        types: vec![empty.clone(), empty, array(0), array(1)],
        ..Module::default()
    };
    module.types[3].supertypes.push(TypeIndex::new(2));
    assert_eq!(validate_module(&module), Ok(()));
    module.types[1].supertypes.push(TypeIndex::new(0));
    assert_eq!(
        validate_module(&module).unwrap_err().kind(),
        &ValidationErrorKind::InvalidSubtype
    );
}

#[test]
fn casts_and_tests_require_a_common_heap_top() {
    for heap in [Heap::Func, Heap::Extern, Heap::Any, Heap::Exn] {
        for target in [Heap::NoFunc, Heap::NoExtern, Heap::I31, Heap::NoExn] {
            let ty = ReferenceType::new(false, HeapType::Abstract(target));
            let valid = matches!(
                (heap, target),
                (Heap::Any, Heap::I31)
                    | (Heap::Func, Heap::NoFunc)
                    | (Heap::Extern, Heap::NoExtern)
                    | (Heap::Exn, Heap::NoExn)
            );
            for op in [Op::ReferenceTest(ty), Op::ReferenceCast(ty)] {
                let module = function(
                    Vec::new(),
                    vec![
                        Op::ReferenceNull(HeapType::Abstract(heap)),
                        op,
                        Op::Simple(SimpleOpcode::new(0x1a).unwrap()),
                    ],
                );
                assert_eq!(
                    validate_module(&module).is_ok(),
                    valid,
                    "{heap:?} → {target:?}"
                );
            }
        }
    }
}

#[test]
fn data_segments_can_initialize_vectors_but_not_references() {
    let type_index = TypeIndex::new(1);
    let data = 0_u32.into();
    let mut module = function(
        Vec::new(),
        vec![
            Op::I32Constant(0),
            Op::I32Constant(1),
            Op::ArrayNewData { type_index, data },
            Op::I32Constant(0),
            Op::I32Constant(0),
            Op::I32Constant(1),
            Op::ArrayInitData { type_index, data },
        ],
    );
    module.data_count = Some(1);
    module.data.push(DataSegment {
        mode: DataMode::Passive,
        bytes: vec![0; 16],
    });
    let array = |value| {
        aggregate(CompositeType::Array(FieldType {
            storage_type: StorageType::Value(value),
            mutable: true,
        }))
    };
    module
        .types
        .push(array(ValueType::Vector(VectorType::V128)));
    assert_eq!(validate_module(&module), Ok(()));
    module.types[1] = array(reference(Heap::Any, true));
    assert_eq!(
        validate_module(&module).unwrap_err().kind(),
        &ValidationErrorKind::InvalidCompositeType
    );
}

#[test]
fn array_length_requires_an_array_reference() {
    for (heap, valid) in [
        (Heap::Array, true),
        (Heap::None, true),
        (Heap::Any, false),
        (Heap::Struct, false),
    ] {
        let module = function(
            vec![I32],
            vec![Op::ReferenceNull(HeapType::Abstract(heap)), Op::ArrayLength],
        );
        assert_eq!(validate_module(&module).is_ok(), valid, "{heap:?}");
    }
}

#[test]
fn external_conversions_preserve_nullability() {
    let mut module = function(
        vec![reference(Heap::Any, false)],
        vec![
            Op::I32Constant(7),
            Op::ReferenceI31,
            Op::ExternConvertAny,
            Op::AnyConvertExtern,
        ],
    );
    assert_eq!(validate_module(&module), Ok(()));
    module.functions[0].body = vec![
        Op::ReferenceNull(HeapType::Abstract(Heap::NoExtern)),
        Op::AnyConvertExtern,
    ];
    assert!(validate_module(&module).is_err());
}

#[test]
fn constant_constructors_accept_subtypes_of_declared_fields() {
    let field = FieldType {
        storage_type: StorageType::Value(reference(Heap::Any, true)),
        mutable: false,
    };
    let mut module = Module {
        types: vec![
            aggregate(CompositeType::Struct(vec![field])),
            aggregate(CompositeType::Array(field)),
        ],
        globals: vec![Global {
            global_type: GlobalType {
                value_type: reference(Heap::Any, false),
                mutability: Mutability::Constant,
            },
            initializer: vec![
                Op::I32Constant(1),
                Op::ReferenceI31,
                Op::StructNew(TypeIndex::new(0)),
                Op::I32Constant(3),
                Op::ArrayNew(TypeIndex::new(1)),
                Op::ReferenceNull(HeapType::Abstract(Heap::NoExtern)),
                Op::AnyConvertExtern,
                Op::ArrayNewFixed {
                    type_index: TypeIndex::new(1),
                    length: 2,
                },
            ],
        }],
        ..Module::default()
    };
    assert_eq!(validate_module(&module), Ok(()));
    module.globals[0].initializer.remove(6);
    assert!(validate_module(&module).is_err());
}

#[test]
fn an_empty_else_can_widen_references() {
    let result = reference(Heap::Any, true);
    let mut module = function(
        vec![result],
        vec![
            Op::I32Constant(7),
            Op::ReferenceI31,
            Op::I32Constant(0),
            Op::If {
                block_type: BlockType::Type(TypeIndex::new(1)),
                then_instructions: Vec::new(),
                else_instructions: Vec::new(),
            },
        ],
    );
    module.types.push(
        FunctionType {
            parameters: vec![reference(Heap::I31, false)],
            results: vec![result],
        }
        .into(),
    );
    assert_eq!(validate_module(&module), Ok(()));
}

#[test]
fn unreachable_reference_results_have_bottom_heap_type_not_bottom_value_type() {
    let unreachable = Op::Simple(SimpleOpcode::new(0x00).unwrap());
    for heap in [Heap::Func, Heap::Extern, Heap::Any, Heap::Exn] {
        let module = function(
            vec![reference(heap, false)],
            vec![unreachable.clone(), Op::ReferenceAsNonNull],
        );
        assert_eq!(validate_module(&module), Ok(()));
    }
    for op in [Op::ReferenceAsNonNull, Op::BranchOnNull(0_u32.into())] {
        let module = function(
            Vec::new(),
            vec![
                unreachable.clone(),
                op.clone(),
                Op::Simple(SimpleOpcode::new(0x45).unwrap()),
                Op::Simple(SimpleOpcode::new(0x1a).unwrap()),
            ],
        );
        assert!(validate_module(&module).is_err());
        let select = function(
            Vec::new(),
            vec![
                unreachable.clone(),
                op,
                Op::I32Constant(0),
                Op::Simple(SimpleOpcode::new(0x1b).unwrap()),
                Op::Simple(SimpleOpcode::new(0x1a).unwrap()),
            ],
        );
        assert!(validate_module(&select).is_err());
    }
    let converted = function(
        vec![reference(Heap::Any, false)],
        vec![unreachable, Op::ExternConvertAny, Op::AnyConvertExtern],
    );
    assert_eq!(validate_module(&converted), Ok(()));
}

#[test]
fn br_table_checks_the_original_operand_against_each_label() {
    let branch = |op, outer| {
        function(
            vec![outer],
            vec![
                Op::Block(
                    BlockType::Value(reference(Heap::Extern, true)),
                    vec![
                        Op::Simple(SimpleOpcode::new(0x00).unwrap()),
                        op,
                        Op::I32Constant(0),
                        Op::BranchTable {
                            targets: vec![0_u32.into(), 1_u32.into()],
                            default: 0_u32.into(),
                        },
                    ],
                ),
                Op::Simple(SimpleOpcode::new(0x00).unwrap()),
            ],
        )
    };
    let outer = reference(Heap::Func, false);
    assert_eq!(
        validate_module(&branch(Op::ReferenceAsNonNull, outer)),
        Ok(())
    );
    assert!(validate_module(&branch(Op::ReferenceAsNonNull, I32)).is_err());
    assert!(
        validate_module(&branch(
            Op::ReferenceNull(HeapType::Abstract(Heap::Extern)),
            outer
        ))
        .is_err()
    );
}

#[test]
fn stack_polymorphism_does_not_erase_explicit_reference_constraints() {
    let unreachable = Op::Simple(SimpleOpcode::new(0x00).unwrap());
    let branch = function(
        vec![I32],
        vec![unreachable.clone(), Op::BranchOnNonNull(0_u32.into())],
    );
    assert!(validate_module(&branch).is_err());
    let select = function(
        vec![reference(Heap::Any, true)],
        vec![
            unreachable,
            Op::ReferenceNull(HeapType::Abstract(Heap::Any)),
            Op::I32Constant(0),
            Op::Simple(SimpleOpcode::new(0x1b).unwrap()),
        ],
    );
    assert!(validate_module(&select).is_err());
}
