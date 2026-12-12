#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::too_many_lines
)]

use crate::instance::{InstanceInner, usize_index};
use crate::interpreter::Frame;
use crate::{Trap, Value};
use std::sync::Arc;
use wasmd_types::{IndexType, MemoryArgument, VectorImmediate};

pub(crate) fn execute(
    opcode: u32,
    immediate: &VectorImmediate,
    instance: &Arc<InstanceInner>,
    frame: &mut Frame,
) -> Result<(), Trap> {
    match opcode {
        0x00..=0x0b | 0x54..=0x5d => execute_memory(opcode, immediate, instance, frame),
        0x0c => {
            let VectorImmediate::Bytes(bytes) = immediate else {
                return Err(type_trap());
            };
            frame.push(Value::V128(*bytes))
        }
        0x0d => shuffle(immediate, frame),
        0x0e | 0x100 => swizzle(frame),
        0x0f..=0x14 => splat(opcode, frame),
        0x15..=0x22 => lane_access(opcode, immediate, frame),
        0x23..=0x40 => integer_compare(opcode, frame),
        0x41..=0x4c => float_compare(opcode, frame),
        0x4d..=0x53 => bitwise(opcode, frame),
        0x5e..=0x5f => float_resize(opcode, frame),
        0x60..=0x66
        | 0x6b..=0x73
        | 0x76..=0x79
        | 0x7b
        | 0x80..=0x93
        | 0x95..=0x9f
        | 0xa0..=0xa1
        | 0xa3..=0xa4
        | 0xa7..=0xae
        | 0xb1
        | 0xb5..=0xba
        | 0xbc..=0xc1
        | 0xc3..=0xc4
        | 0xc7..=0xce
        | 0xd1
        | 0xd5..=0xdf
        | 0x111..=0x113 => integer_numeric(opcode, frame),
        0x67..=0x6a | 0x74..=0x75 | 0x7a | 0x94 | 0xe0..=0xe1 | 0xe3..=0xf7 | 0x105..=0x110 => {
            float_numeric(opcode, frame)
        }
        0x7c..=0x7f => pairwise_add(opcode, frame),
        0xf8..=0xff | 0x101..=0x104 => conversion(opcode, frame),
        _ => Err(Trap::Host(format!("unsupported SIMD opcode 0x{opcode:x}"))),
    }
}

fn execute_memory(
    opcode: u32,
    immediate: &VectorImmediate,
    instance: &InstanceInner,
    frame: &mut Frame,
) -> Result<(), Trap> {
    let (argument, lane) = match immediate {
        VectorImmediate::Memory(argument) => (*argument, None),
        VectorImmediate::MemoryLane { argument, lane } => (*argument, Some(*lane)),
        _ => return Err(type_trap()),
    };
    let memory = instance
        .memories
        .get(usize_index(argument.memory.as_u32()))
        .ok_or(Trap::MemoryOutOfBounds)?;
    let index_type = memory.index_type()?;
    if opcode == 0x0b {
        let vector = pop_v128(frame)?;
        let address = address(pop_address(frame, index_type)?, argument)?;
        return memory.write(address, &vector);
    }
    if (0x58..=0x5b).contains(&opcode) {
        let vector = pop_v128(frame)?;
        let address = address(pop_address(frame, index_type)?, argument)?;
        let width = 1_usize << (opcode - 0x58);
        let start = usize::from(lane.ok_or_else(type_trap)?) * width;
        return memory.write(address, &vector[start..start + width]);
    }
    if (0x54..=0x57).contains(&opcode) {
        let mut vector = pop_v128(frame)?;
        let address = address(pop_address(frame, index_type)?, argument)?;
        let width = 1_usize << (opcode - 0x54);
        let start = usize::from(lane.ok_or_else(type_trap)?) * width;
        memory.read(address, &mut vector[start..start + width])?;
        return frame.push(Value::V128(vector));
    }
    let address = address(pop_address(frame, index_type)?, argument)?;
    let vector = match opcode {
        0x00 => {
            let mut bytes = [0; 16];
            memory.read(address, &mut bytes)?;
            bytes
        }
        0x01 | 0x02 => {
            let mut source = [0; 8];
            memory.read(address, &mut source)?;
            from_u16_lanes(core::array::from_fn(|index| {
                if opcode == 0x01 {
                    i16_bits(i16::from(i8::from_ne_bytes([source[index]])))
                } else {
                    u16::from(source[index])
                }
            }))
        }
        0x03 | 0x04 => {
            let mut source = [0; 8];
            memory.read(address, &mut source)?;
            from_u32_lanes(core::array::from_fn(|index| {
                let value = u16::from_le_bytes([source[index * 2], source[index * 2 + 1]]);
                if opcode == 0x03 {
                    i32_bits(i32::from(signed_i16(value)))
                } else {
                    u32::from(value)
                }
            }))
        }
        0x05 | 0x06 => {
            let mut source = [0; 8];
            memory.read(address, &mut source)?;
            from_u64_lanes(core::array::from_fn(|index| {
                let start = index * 4;
                let value =
                    u32::from_le_bytes(source[start..start + 4].try_into().unwrap_or([0; 4]));
                if opcode == 0x05 {
                    i64_bits(i64::from(signed_i32(value)))
                } else {
                    u64::from(value)
                }
            }))
        }
        0x07..=0x0a => {
            let width = 1_usize << (opcode - 0x07);
            let mut scalar = [0; 8];
            memory.read(address, &mut scalar[..width])?;
            core::array::from_fn(|index| scalar[index % width])
        }
        0x5c => {
            let mut bytes = [0; 16];
            memory.read(address, &mut bytes[..4])?;
            bytes
        }
        0x5d => {
            let mut bytes = [0; 16];
            memory.read(address, &mut bytes[..8])?;
            bytes
        }
        _ => return Err(type_trap()),
    };
    frame.push(Value::V128(vector))
}

fn shuffle(immediate: &VectorImmediate, frame: &mut Frame) -> Result<(), Trap> {
    let VectorImmediate::Shuffle(lanes) = immediate else {
        return Err(type_trap());
    };
    let right = pop_v128(frame)?;
    let left = pop_v128(frame)?;
    let combined: [u8; 32] = core::array::from_fn(|index| {
        if index < 16 {
            left[index]
        } else {
            right[index - 16]
        }
    });
    frame.push(Value::V128(core::array::from_fn(|index| {
        combined[usize::from(lanes[index])]
    })))
}

fn swizzle(frame: &mut Frame) -> Result<(), Trap> {
    let indices = pop_v128(frame)?;
    let source = pop_v128(frame)?;
    frame.push(Value::V128(core::array::from_fn(|index| {
        source
            .get(usize::from(indices[index]))
            .copied()
            .unwrap_or(0)
    })))
}

fn splat(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let vector = match opcode {
        0x0f => [frame.pop_i32()?.to_le_bytes()[0]; 16],
        0x10 => from_u16_lanes(
            [u16::from_le_bytes(
                frame.pop_i32()?.to_le_bytes()[..2]
                    .try_into()
                    .unwrap_or([0; 2]),
            ); 8],
        ),
        0x11 => from_u32_lanes([frame.pop_i32()?; 4]),
        0x12 => from_u64_lanes([frame.pop_i64()?; 2]),
        0x13 => from_u32_lanes([frame.pop_f32()?.to_bits(); 4]),
        0x14 => from_u64_lanes([frame.pop_f64()?.to_bits(); 2]),
        _ => return Err(type_trap()),
    };
    frame.push(Value::V128(vector))
}

fn lane_access(opcode: u32, immediate: &VectorImmediate, frame: &mut Frame) -> Result<(), Trap> {
    let VectorImmediate::Lane(lane) = immediate else {
        return Err(type_trap());
    };
    let lane = usize::from(*lane);
    match opcode {
        0x15 | 0x16 => {
            let vector = pop_v128(frame)?;
            let value = if opcode == 0x15 {
                i32_bits(i32::from(i8::from_ne_bytes([vector[lane]])))
            } else {
                u32::from(vector[lane])
            };
            frame.push(Value::I32(value))
        }
        0x17 => {
            let value = frame.pop_i32()?.to_le_bytes()[0];
            let mut vector = pop_v128(frame)?;
            vector[lane] = value;
            frame.push(Value::V128(vector))
        }
        0x18 | 0x19 => {
            let value = u16_lanes(pop_v128(frame)?)[lane];
            frame.push(Value::I32(if opcode == 0x18 {
                i32_bits(i32::from(signed_i16(value)))
            } else {
                u32::from(value)
            }))
        }
        0x1a => {
            let value = frame.pop_i32()?.to_le_bytes();
            let mut vector = pop_v128(frame)?;
            vector[lane * 2..lane * 2 + 2].copy_from_slice(&value[..2]);
            frame.push(Value::V128(vector))
        }
        0x1b => {
            let value = pop_v128(frame)?;
            frame.push(Value::I32(u32_lanes(value)[lane]))
        }
        0x1c => {
            let value = frame.pop_i32()?.to_le_bytes();
            let mut vector = pop_v128(frame)?;
            vector[lane * 4..lane * 4 + 4].copy_from_slice(&value);
            frame.push(Value::V128(vector))
        }
        0x1d => {
            let value = pop_v128(frame)?;
            frame.push(Value::I64(u64_lanes(value)[lane]))
        }
        0x1e => {
            let value = frame.pop_i64()?.to_le_bytes();
            let mut vector = pop_v128(frame)?;
            vector[lane * 8..lane * 8 + 8].copy_from_slice(&value);
            frame.push(Value::V128(vector))
        }
        0x1f => {
            let value = pop_v128(frame)?;
            frame.push(Value::F32(u32_lanes(value)[lane]))
        }
        0x20 => {
            let value = frame.pop_f32()?.to_bits().to_le_bytes();
            let mut vector = pop_v128(frame)?;
            vector[lane * 4..lane * 4 + 4].copy_from_slice(&value);
            frame.push(Value::V128(vector))
        }
        0x21 => {
            let value = pop_v128(frame)?;
            frame.push(Value::F64(u64_lanes(value)[lane]))
        }
        0x22 => {
            let value = frame.pop_f64()?.to_bits().to_le_bytes();
            let mut vector = pop_v128(frame)?;
            vector[lane * 8..lane * 8 + 8].copy_from_slice(&value);
            frame.push(Value::V128(vector))
        }
        _ => Err(type_trap()),
    }
}

fn integer_compare(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let right = pop_v128(frame)?;
    let left = pop_v128(frame)?;
    let result = match opcode {
        0x23..=0x2c => {
            core::array::from_fn(|i| bool_byte(compare_u8(opcode - 0x23, left[i], right[i])))
        }
        0x2d..=0x36 => from_u16_lanes(core::array::from_fn(|i| {
            bool_u16(compare_u16(
                opcode - 0x2d,
                u16_lanes(left)[i],
                u16_lanes(right)[i],
            ))
        })),
        0x37..=0x40 => from_u32_lanes(core::array::from_fn(|i| {
            bool_u32(compare_u32(
                opcode - 0x37,
                u32_lanes(left)[i],
                u32_lanes(right)[i],
            ))
        })),
        _ => return Err(type_trap()),
    };
    frame.push(Value::V128(result))
}

fn float_compare(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let right = pop_v128(frame)?;
    let left = pop_v128(frame)?;
    let result = if opcode <= 0x46 {
        from_u32_lanes(core::array::from_fn(|i| {
            bool_u32(compare_float(
                opcode - 0x41,
                f64::from(f32::from_bits(u32_lanes(left)[i])),
                f64::from(f32::from_bits(u32_lanes(right)[i])),
            ))
        }))
    } else {
        from_u64_lanes(core::array::from_fn(|i| {
            bool_u64(compare_float(
                opcode - 0x47,
                f64::from_bits(u64_lanes(left)[i]),
                f64::from_bits(u64_lanes(right)[i]),
            ))
        }))
    };
    frame.push(Value::V128(result))
}

fn bitwise(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    match opcode {
        0x4d => {
            let value = pop_v128(frame)?;
            frame.push(Value::V128(value.map(|byte| !byte)))
        }
        0x4e..=0x51 => {
            let right = pop_v128(frame)?;
            let left = pop_v128(frame)?;
            frame.push(Value::V128(core::array::from_fn(|i| match opcode {
                0x4e => left[i] & right[i],
                0x4f => left[i] & !right[i],
                0x50 => left[i] | right[i],
                _ => left[i] ^ right[i],
            })))
        }
        0x52 => {
            let mask = pop_v128(frame)?;
            let right = pop_v128(frame)?;
            let left = pop_v128(frame)?;
            frame.push(Value::V128(core::array::from_fn(|i| {
                (left[i] & mask[i]) | (right[i] & !mask[i])
            })))
        }
        0x53 => {
            let value = pop_v128(frame)?;
            frame.push(Value::I32(u32::from(value.iter().any(|byte| *byte != 0))))
        }
        _ => Err(type_trap()),
    }
}

fn integer_numeric(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    match opcode {
        0x60..=0x64 | 0x6b..=0x73 | 0x76..=0x79 | 0x7b => integer_i8(opcode, frame),
        0x65..=0x66 => narrow_i16(opcode, frame),
        0x80..=0x84 | 0x8b..=0x93 | 0x95..=0x9b | 0x111 => integer_i16(opcode, frame),
        0x85..=0x86 => narrow_i32(opcode, frame),
        0x87..=0x8a => extend_i8(opcode, frame),
        0x9c..=0x9f => extmul_i8(opcode, frame),
        0xa0..=0xa1 | 0xa3..=0xa4 | 0xab..=0xae | 0xb1 | 0xb5..=0xba => integer_i32(opcode, frame),
        0xa7..=0xaa => extend_i16(opcode, frame),
        0xbc..=0xbf => extmul_i16(opcode, frame),
        0xc0..=0xc1 | 0xc3..=0xc4 | 0xcb..=0xce | 0xd1 | 0xd5..=0xdb => integer_i64(opcode, frame),
        0xc7..=0xca => extend_i32(opcode, frame),
        0xdc..=0xdf => extmul_i32(opcode, frame),
        0x112 => relaxed_dot(frame),
        0x113 => relaxed_dot_add(frame),
        _ => Err(type_trap()),
    }
}

fn integer_i8(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    if matches!(opcode, 0x60..=0x62) {
        let value = pop_v128(frame)?;
        return frame.push(Value::V128(core::array::from_fn(|i| match opcode {
            0x60 => i8_bits(signed_i8(value[i]).wrapping_abs()),
            0x61 => i8_bits(signed_i8(value[i]).wrapping_neg()),
            _ => value[i].count_ones() as u8,
        })));
    }
    if opcode == 0x63 {
        return all_true_u8(frame);
    }
    if opcode == 0x64 {
        let value = pop_v128(frame)?;
        let mask = value
            .iter()
            .enumerate()
            .fold(0_u32, |mask, (i, lane)| mask | (u32::from(lane >> 7) << i));
        return frame.push(Value::I32(mask));
    }
    if matches!(opcode, 0x6b..=0x6d) {
        let shift = frame.pop_i32()? & 7;
        let value = pop_v128(frame)?;
        return frame.push(Value::V128(core::array::from_fn(|i| match opcode {
            0x6b => value[i].wrapping_shl(shift),
            0x6c => i8_bits(signed_i8(value[i]) >> shift),
            _ => value[i] >> shift,
        })));
    }
    let right = pop_v128(frame)?;
    let left = pop_v128(frame)?;
    frame.push(Value::V128(core::array::from_fn(|i| match opcode {
        0x6e => left[i].wrapping_add(right[i]),
        0x6f => i8_bits(signed_i8(left[i]).saturating_add(signed_i8(right[i]))),
        0x70 => left[i].saturating_add(right[i]),
        0x71 => left[i].wrapping_sub(right[i]),
        0x72 => i8_bits(signed_i8(left[i]).saturating_sub(signed_i8(right[i]))),
        0x73 => left[i].saturating_sub(right[i]),
        0x76 => i8_bits(signed_i8(left[i]).min(signed_i8(right[i]))),
        0x77 => left[i].min(right[i]),
        0x78 => i8_bits(signed_i8(left[i]).max(signed_i8(right[i]))),
        0x79 => left[i].max(right[i]),
        0x7b => (u16::from(left[i]) + u16::from(right[i])).div_ceil(2) as u8,
        _ => 0,
    })))
}

fn integer_i16(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    if matches!(opcode, 0x80..=0x81) {
        let lanes = u16_lanes(pop_v128(frame)?);
        return frame.push(Value::V128(from_u16_lanes(core::array::from_fn(|i| {
            let value = signed_i16(lanes[i]);
            i16_bits(if opcode == 0x80 {
                value.wrapping_abs()
            } else {
                value.wrapping_neg()
            })
        }))));
    }
    if opcode == 0x83 {
        let lanes = u16_lanes(pop_v128(frame)?);
        return frame.push(Value::I32(u32::from(lanes.iter().all(|lane| *lane != 0))));
    }
    if opcode == 0x84 {
        let lanes = u16_lanes(pop_v128(frame)?);
        let mask = lanes
            .iter()
            .enumerate()
            .fold(0_u32, |mask, (i, lane)| mask | (u32::from(lane >> 15) << i));
        return frame.push(Value::I32(mask));
    }
    if matches!(opcode, 0x8b..=0x8d) {
        let shift = frame.pop_i32()? & 15;
        let lanes = u16_lanes(pop_v128(frame)?);
        return frame.push(Value::V128(from_u16_lanes(core::array::from_fn(
            |i| match opcode {
                0x8b => lanes[i].wrapping_shl(shift),
                0x8c => i16_bits(signed_i16(lanes[i]) >> shift),
                _ => lanes[i] >> shift,
            },
        ))));
    }
    let right = u16_lanes(pop_v128(frame)?);
    let left = u16_lanes(pop_v128(frame)?);
    frame.push(Value::V128(from_u16_lanes(core::array::from_fn(|i| {
        let ls = signed_i16(left[i]);
        let rs = signed_i16(right[i]);
        match opcode {
            0x82 | 0x111 => q15mulr(ls, rs),
            0x8e => left[i].wrapping_add(right[i]),
            0x8f => i16_bits(ls.saturating_add(rs)),
            0x90 => left[i].saturating_add(right[i]),
            0x91 => left[i].wrapping_sub(right[i]),
            0x92 => i16_bits(ls.saturating_sub(rs)),
            0x93 => left[i].saturating_sub(right[i]),
            0x95 => left[i].wrapping_mul(right[i]),
            0x96 => i16_bits(ls.min(rs)),
            0x97 => left[i].min(right[i]),
            0x98 => i16_bits(ls.max(rs)),
            0x99 => left[i].max(right[i]),
            0x9b => (u32::from(left[i]) + u32::from(right[i])).div_ceil(2) as u16,
            _ => 0,
        }
    }))))
}

fn integer_i32(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    if matches!(opcode, 0xa0..=0xa1) {
        let lanes = u32_lanes(pop_v128(frame)?);
        return frame.push(Value::V128(from_u32_lanes(core::array::from_fn(|i| {
            let value = signed_i32(lanes[i]);
            i32_bits(if opcode == 0xa0 {
                value.wrapping_abs()
            } else {
                value.wrapping_neg()
            })
        }))));
    }
    if opcode == 0xa3 {
        let value = pop_v128(frame)?;
        return frame.push(Value::I32(u32::from(
            u32_lanes(value).iter().all(|x| *x != 0),
        )));
    }
    if opcode == 0xa4 {
        let lanes = u32_lanes(pop_v128(frame)?);
        return frame.push(Value::I32(
            lanes
                .iter()
                .enumerate()
                .fold(0, |mask, (i, lane)| mask | ((lane >> 31) << i)),
        ));
    }
    if matches!(opcode, 0xab..=0xad) {
        let shift = frame.pop_i32()? & 31;
        let lanes = u32_lanes(pop_v128(frame)?);
        return frame.push(Value::V128(from_u32_lanes(core::array::from_fn(
            |i| match opcode {
                0xab => lanes[i].wrapping_shl(shift),
                0xac => i32_bits(signed_i32(lanes[i]) >> shift),
                _ => lanes[i] >> shift,
            },
        ))));
    }
    let right = u32_lanes(pop_v128(frame)?);
    let left = u32_lanes(pop_v128(frame)?);
    frame.push(Value::V128(from_u32_lanes(core::array::from_fn(
        |i| match opcode {
            0xae => left[i].wrapping_add(right[i]),
            0xb1 => left[i].wrapping_sub(right[i]),
            0xb5 => left[i].wrapping_mul(right[i]),
            0xb6 => i32_bits(signed_i32(left[i]).min(signed_i32(right[i]))),
            0xb7 => left[i].min(right[i]),
            0xb8 => i32_bits(signed_i32(left[i]).max(signed_i32(right[i]))),
            0xb9 => left[i].max(right[i]),
            0xba => {
                let l16 = u16_lanes(from_u32_lanes(left));
                let r16 = u16_lanes(from_u32_lanes(right));
                i32_bits(
                    (i32::from(signed_i16(l16[i * 2])) * i32::from(signed_i16(r16[i * 2])))
                        .wrapping_add(
                            i32::from(signed_i16(l16[i * 2 + 1]))
                                * i32::from(signed_i16(r16[i * 2 + 1])),
                        ),
                )
            }
            _ => 0,
        },
    ))))
}

fn integer_i64(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    if matches!(opcode, 0xc0..=0xc1) {
        let lanes = u64_lanes(pop_v128(frame)?);
        return frame.push(Value::V128(from_u64_lanes(core::array::from_fn(|i| {
            let value = signed_i64(lanes[i]);
            i64_bits(if opcode == 0xc0 {
                value.wrapping_abs()
            } else {
                value.wrapping_neg()
            })
        }))));
    }
    if opcode == 0xc3 {
        let value = pop_v128(frame)?;
        return frame.push(Value::I32(u32::from(
            u64_lanes(value).iter().all(|x| *x != 0),
        )));
    }
    if opcode == 0xc4 {
        let lanes = u64_lanes(pop_v128(frame)?);
        return frame.push(Value::I32(
            lanes
                .iter()
                .enumerate()
                .fold(0, |mask, (i, lane)| mask | (((lane >> 63) as u32) << i)),
        ));
    }
    if matches!(opcode, 0xcb..=0xcd) {
        let shift = frame.pop_i32()? & 63;
        let lanes = u64_lanes(pop_v128(frame)?);
        return frame.push(Value::V128(from_u64_lanes(core::array::from_fn(
            |i| match opcode {
                0xcb => lanes[i].wrapping_shl(shift),
                0xcc => i64_bits(signed_i64(lanes[i]) >> shift),
                _ => lanes[i] >> shift,
            },
        ))));
    }
    let right = u64_lanes(pop_v128(frame)?);
    let left = u64_lanes(pop_v128(frame)?);
    frame.push(Value::V128(from_u64_lanes(core::array::from_fn(
        |i| match opcode {
            0xce => left[i].wrapping_add(right[i]),
            0xd1 => left[i].wrapping_sub(right[i]),
            0xd5 => left[i].wrapping_mul(right[i]),
            0xd6 => bool_u64(left[i] == right[i]),
            0xd7 => bool_u64(left[i] != right[i]),
            0xd8 => bool_u64(signed_i64(left[i]) < signed_i64(right[i])),
            0xd9 => bool_u64(signed_i64(left[i]) > signed_i64(right[i])),
            0xda => bool_u64(signed_i64(left[i]) <= signed_i64(right[i])),
            0xdb => bool_u64(signed_i64(left[i]) >= signed_i64(right[i])),
            _ => 0,
        },
    ))))
}

fn narrow_i16(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let right = u16_lanes(pop_v128(frame)?);
    let left = u16_lanes(pop_v128(frame)?);
    frame.push(Value::V128(core::array::from_fn(|i| {
        let value = if i < 8 { left[i] } else { right[i - 8] };
        if opcode == 0x65 {
            i8_bits(signed_i16(value).clamp(i16::from(i8::MIN), i16::from(i8::MAX)) as i8)
        } else {
            signed_i16(value).clamp(0, 255) as u8
        }
    })))
}

fn narrow_i32(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let right = u32_lanes(pop_v128(frame)?);
    let left = u32_lanes(pop_v128(frame)?);
    frame.push(Value::V128(from_u16_lanes(core::array::from_fn(|i| {
        let value = if i < 4 { left[i] } else { right[i - 4] };
        if opcode == 0x85 {
            i16_bits(signed_i32(value).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16)
        } else {
            signed_i32(value).clamp(0, 65_535) as u16
        }
    }))))
}

fn extend_i8(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let source = pop_v128(frame)?;
    let high = matches!(opcode, 0x88 | 0x8a);
    let signed = matches!(opcode, 0x87 | 0x88);
    frame.push(Value::V128(from_u16_lanes(core::array::from_fn(|i| {
        let value = source[i + usize::from(high) * 8];
        if signed {
            i16_bits(i16::from(signed_i8(value)))
        } else {
            u16::from(value)
        }
    }))))
}

fn extend_i16(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let source = u16_lanes(pop_v128(frame)?);
    let high = matches!(opcode, 0xa8 | 0xaa);
    let signed = matches!(opcode, 0xa7 | 0xa8);
    frame.push(Value::V128(from_u32_lanes(core::array::from_fn(|i| {
        let value = source[i + usize::from(high) * 4];
        if signed {
            i32_bits(i32::from(signed_i16(value)))
        } else {
            u32::from(value)
        }
    }))))
}

fn extend_i32(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let source = u32_lanes(pop_v128(frame)?);
    let high = matches!(opcode, 0xc8 | 0xca);
    let signed = matches!(opcode, 0xc7 | 0xc8);
    frame.push(Value::V128(from_u64_lanes(core::array::from_fn(|i| {
        let value = source[i + usize::from(high) * 2];
        if signed {
            i64_bits(i64::from(signed_i32(value)))
        } else {
            u64::from(value)
        }
    }))))
}

fn extmul_i8(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let right = pop_v128(frame)?;
    let left = pop_v128(frame)?;
    let high = matches!(opcode, 0x9d | 0x9f);
    let signed = matches!(opcode, 0x9c | 0x9d);
    frame.push(Value::V128(from_u16_lanes(core::array::from_fn(|i| {
        let index = i + usize::from(high) * 8;
        if signed {
            i16_bits(i16::from(signed_i8(left[index])) * i16::from(signed_i8(right[index])))
        } else {
            u16::from(left[index]) * u16::from(right[index])
        }
    }))))
}

fn extmul_i16(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let right = u16_lanes(pop_v128(frame)?);
    let left = u16_lanes(pop_v128(frame)?);
    let high = matches!(opcode, 0xbd | 0xbf);
    let signed = matches!(opcode, 0xbc | 0xbd);
    frame.push(Value::V128(from_u32_lanes(core::array::from_fn(|i| {
        let index = i + usize::from(high) * 4;
        if signed {
            i32_bits(i32::from(signed_i16(left[index])) * i32::from(signed_i16(right[index])))
        } else {
            u32::from(left[index]) * u32::from(right[index])
        }
    }))))
}

fn extmul_i32(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let right = u32_lanes(pop_v128(frame)?);
    let left = u32_lanes(pop_v128(frame)?);
    let high = matches!(opcode, 0xdd | 0xdf);
    let signed = matches!(opcode, 0xdc | 0xdd);
    frame.push(Value::V128(from_u64_lanes(core::array::from_fn(|i| {
        let index = i + usize::from(high) * 2;
        if signed {
            i64_bits(i64::from(signed_i32(left[index])) * i64::from(signed_i32(right[index])))
        } else {
            u64::from(left[index]) * u64::from(right[index])
        }
    }))))
}

fn pairwise_add(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let vector = pop_v128(frame)?;
    if opcode <= 0x7d {
        frame.push(Value::V128(from_u16_lanes(core::array::from_fn(|i| {
            if opcode == 0x7c {
                i16_bits(
                    i16::from(signed_i8(vector[i * 2])) + i16::from(signed_i8(vector[i * 2 + 1])),
                )
            } else {
                u16::from(vector[i * 2]) + u16::from(vector[i * 2 + 1])
            }
        }))))
    } else {
        let lanes = u16_lanes(vector);
        frame.push(Value::V128(from_u32_lanes(core::array::from_fn(|i| {
            if opcode == 0x7e {
                i32_bits(
                    i32::from(signed_i16(lanes[i * 2])) + i32::from(signed_i16(lanes[i * 2 + 1])),
                )
            } else {
                u32::from(lanes[i * 2]) + u32::from(lanes[i * 2 + 1])
            }
        }))))
    }
}

fn float_resize(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let vector = pop_v128(frame)?;
    if opcode == 0x5e {
        let source = u64_lanes(vector);
        frame.push(Value::V128(from_u32_lanes([
            (f64::from_bits(source[0]) as f32).to_bits(),
            (f64::from_bits(source[1]) as f32).to_bits(),
            0,
            0,
        ])))
    } else {
        let source = u32_lanes(vector);
        frame.push(Value::V128(from_u64_lanes([
            f64::from(f32::from_bits(source[0])).to_bits(),
            f64::from(f32::from_bits(source[1])).to_bits(),
        ])))
    }
}

fn float_numeric(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    if matches!(opcode, 0x67..=0x6a | 0xe0..=0xe1 | 0xe3) {
        let lanes = u32_lanes(pop_v128(frame)?);
        return frame.push(Value::V128(from_u32_lanes(core::array::from_fn(|i| {
            if opcode == 0xe0 {
                return lanes[i] & 0x7fff_ffff;
            }
            if opcode == 0xe1 {
                return lanes[i] ^ 0x8000_0000;
            }
            let value = f32::from_bits(lanes[i]);
            match opcode {
                // As in scalar arithmetic, quiet signaling NaNs after abs/neg.
                _ if value.is_nan() => f32::NAN,
                0x67 => value.ceil(),
                0x68 => value.floor(),
                0x69 => value.trunc(),
                0x6a => value.round_ties_even(),
                _ => value.sqrt(),
            }
            .to_bits()
        }))));
    }
    if matches!(opcode, 0x74..=0x75 | 0x7a | 0x94 | 0xec..=0xed | 0xef) {
        let lanes = u64_lanes(pop_v128(frame)?);
        return frame.push(Value::V128(from_u64_lanes(core::array::from_fn(|i| {
            if opcode == 0xec {
                return lanes[i] & 0x7fff_ffff_ffff_ffff;
            }
            if opcode == 0xed {
                return lanes[i] ^ 0x8000_0000_0000_0000;
            }
            let value = f64::from_bits(lanes[i]);
            match opcode {
                _ if value.is_nan() => f64::NAN,
                0x74 => value.ceil(),
                0x75 => value.floor(),
                0x7a => value.trunc(),
                0x94 => value.round_ties_even(),
                _ => value.sqrt(),
            }
            .to_bits()
        }))));
    }
    if matches!(opcode, 0x105..=0x108) {
        let addend = pop_v128(frame)?;
        let right = pop_v128(frame)?;
        let left = pop_v128(frame)?;
        if opcode <= 0x106 {
            let left_lanes = u32_lanes(left);
            let right_lanes = u32_lanes(right);
            let addend_lanes = u32_lanes(addend);
            return frame.push(Value::V128(from_u32_lanes(core::array::from_fn(|i| {
                let left = f32::from_bits(left_lanes[i]);
                let right = f32::from_bits(right_lanes[i]);
                let addend = f32::from_bits(addend_lanes[i]);
                (if opcode == 0x105 {
                    left * right + addend
                } else {
                    (-left) * right + addend
                })
                .to_bits()
            }))));
        }
        let left_lanes = u64_lanes(left);
        let right_lanes = u64_lanes(right);
        let addend_lanes = u64_lanes(addend);
        return frame.push(Value::V128(from_u64_lanes(core::array::from_fn(|i| {
            let left = f64::from_bits(left_lanes[i]);
            let right = f64::from_bits(right_lanes[i]);
            let addend = f64::from_bits(addend_lanes[i]);
            (if opcode == 0x107 {
                left * right + addend
            } else {
                (-left) * right + addend
            })
            .to_bits()
        }))));
    }
    if matches!(opcode, 0x109..=0x10c) {
        return bitwise(0x52, frame);
    }
    let right = pop_v128(frame)?;
    let left = pop_v128(frame)?;
    if matches!(opcode, 0xe4..=0xeb | 0x10d..=0x10e) {
        let a = u32_lanes(left);
        let b = u32_lanes(right);
        frame.push(Value::V128(from_u32_lanes(core::array::from_fn(|i| {
            float_binary_f32(opcode, f32::from_bits(a[i]), f32::from_bits(b[i])).to_bits()
        }))))
    } else {
        let a = u64_lanes(left);
        let b = u64_lanes(right);
        frame.push(Value::V128(from_u64_lanes(core::array::from_fn(|i| {
            float_binary_f64(opcode, f64::from_bits(a[i]), f64::from_bits(b[i])).to_bits()
        }))))
    }
}

fn conversion(opcode: u32, frame: &mut Frame) -> Result<(), Trap> {
    let vector = pop_v128(frame)?;
    let result = match opcode {
        0xf8 | 0xf9 | 0x101 | 0x102 => {
            let source = u32_lanes(vector);
            from_u32_lanes(core::array::from_fn(|i| {
                sat_f64_to_u32(
                    f64::from(f32::from_bits(source[i])),
                    opcode == 0xf8 || opcode == 0x101,
                )
            }))
        }
        0xfa | 0xfb => {
            let source = u32_lanes(vector);
            from_u32_lanes(core::array::from_fn(|i| {
                (if opcode == 0xfa {
                    signed_i32(source[i]) as f32
                } else {
                    source[i] as f32
                })
                .to_bits()
            }))
        }
        0xfc | 0xfd | 0x103 | 0x104 => {
            let source = u64_lanes(vector);
            from_u32_lanes([
                sat_f64_to_u32(f64::from_bits(source[0]), opcode == 0xfc || opcode == 0x103),
                sat_f64_to_u32(f64::from_bits(source[1]), opcode == 0xfc || opcode == 0x103),
                0,
                0,
            ])
        }
        0xfe | 0xff => {
            let source = u32_lanes(vector);
            from_u64_lanes([
                (if opcode == 0xfe {
                    f64::from(signed_i32(source[0]))
                } else {
                    f64::from(source[0])
                })
                .to_bits(),
                (if opcode == 0xfe {
                    f64::from(signed_i32(source[1]))
                } else {
                    f64::from(source[1])
                })
                .to_bits(),
            ])
        }
        _ => return Err(type_trap()),
    };
    frame.push(Value::V128(result))
}

fn relaxed_dot(frame: &mut Frame) -> Result<(), Trap> {
    let right = pop_v128(frame)?;
    let left = pop_v128(frame)?;
    frame.push(Value::V128(from_u16_lanes(core::array::from_fn(|i| {
        // Core 3.0: choose signed operands and wrapping i16 addition.
        // Two (-128 * -128) products sum to 32768, even in checked builds.
        let product = |j: usize| i16::from(signed_i8(left[j])) * i16::from(signed_i8(right[j]));
        i16_bits(product(i * 2).wrapping_add(product(i * 2 + 1)))
    }))))
}

fn relaxed_dot_add(frame: &mut Frame) -> Result<(), Trap> {
    // The accumulating variant chooses the permitted wide i32 intermediate.
    let addend = u32_lanes(pop_v128(frame)?);
    let right = pop_v128(frame)?;
    let left = pop_v128(frame)?;
    frame.push(Value::V128(from_u32_lanes(core::array::from_fn(|i| {
        let dot = (0..4)
            .map(|j| i32::from(signed_i8(left[i * 4 + j])) * i32::from(signed_i8(right[i * 4 + j])))
            .fold(0_i32, i32::wrapping_add);
        addend[i].wrapping_add(i32_bits(dot))
    }))))
}

fn compare_u8(op: u32, left: u8, right: u8) -> bool {
    match op {
        0 => left == right,
        1 => left != right,
        2 => signed_i8(left) < signed_i8(right),
        3 => left < right,
        4 => signed_i8(left) > signed_i8(right),
        5 => left > right,
        6 => signed_i8(left) <= signed_i8(right),
        7 => left <= right,
        8 => signed_i8(left) >= signed_i8(right),
        _ => left >= right,
    }
}
fn compare_u16(op: u32, left: u16, right: u16) -> bool {
    match op {
        0 => left == right,
        1 => left != right,
        2 => signed_i16(left) < signed_i16(right),
        3 => left < right,
        4 => signed_i16(left) > signed_i16(right),
        5 => left > right,
        6 => signed_i16(left) <= signed_i16(right),
        7 => left <= right,
        8 => signed_i16(left) >= signed_i16(right),
        _ => left >= right,
    }
}
fn compare_u32(op: u32, left: u32, right: u32) -> bool {
    match op {
        0 => left == right,
        1 => left != right,
        2 => signed_i32(left) < signed_i32(right),
        3 => left < right,
        4 => signed_i32(left) > signed_i32(right),
        5 => left > right,
        6 => signed_i32(left) <= signed_i32(right),
        7 => left <= right,
        8 => signed_i32(left) >= signed_i32(right),
        _ => left >= right,
    }
}
fn compare_float(op: u32, left: f64, right: f64) -> bool {
    match op {
        0 => left == right,
        1 => left != right,
        2 => left < right,
        3 => left > right,
        4 => left <= right,
        _ => left >= right,
    }
}

fn float_binary_f32(opcode: u32, a: f32, b: f32) -> f32 {
    match opcode {
        0xe4 => a + b,
        0xe5 => a - b,
        0xe6 => a * b,
        0xe7 => a / b,
        0xe8 | 0x10d => min_f32(a, b),
        0xe9 | 0x10e => max_f32(a, b),
        0xea => {
            if b < a {
                b
            } else {
                a
            }
        }
        0xeb => {
            if b > a {
                b
            } else {
                a
            }
        }
        _ => unreachable!("float binary opcode is checked by the dispatcher"),
    }
}
fn float_binary_f64(opcode: u32, a: f64, b: f64) -> f64 {
    match opcode {
        0xf0 => a + b,
        0xf1 => a - b,
        0xf2 => a * b,
        0xf3 => a / b,
        0xf4 | 0x10f => min_f64(a, b),
        0xf5 | 0x110 => max_f64(a, b),
        0xf6 => {
            if b < a {
                b
            } else {
                a
            }
        }
        0xf7 => {
            if b > a {
                b
            } else {
                a
            }
        }
        _ => unreachable!("float binary opcode is checked by the dispatcher"),
    }
}
fn min_f32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        a + b
    } else if a == b {
        f32::from_bits(a.to_bits() | b.to_bits())
    } else if a < b {
        a
    } else {
        b
    }
}
fn max_f32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        a + b
    } else if a == b {
        f32::from_bits(a.to_bits() & b.to_bits())
    } else if a > b {
        a
    } else {
        b
    }
}
fn min_f64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        a + b
    } else if a == b {
        f64::from_bits(a.to_bits() | b.to_bits())
    } else if a < b {
        a
    } else {
        b
    }
}
fn max_f64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        a + b
    } else if a == b {
        f64::from_bits(a.to_bits() & b.to_bits())
    } else if a > b {
        a
    } else {
        b
    }
}

fn q15mulr(a: i16, b: i16) -> u16 {
    i16_bits(
        (((i32::from(a) * i32::from(b) + 0x4000) >> 15)
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX))) as i16,
    )
}
fn sat_f64_to_u32(value: f64, signed: bool) -> u32 {
    if value.is_nan() {
        0
    } else if signed {
        i32_bits(value.trunc().clamp(-2_147_483_648.0, 2_147_483_647.0) as i32)
    } else {
        value.trunc().clamp(0.0, 4_294_967_295.0) as u32
    }
}
fn all_true_u8(frame: &mut Frame) -> Result<(), Trap> {
    let value = pop_v128(frame)?;
    frame.push(Value::I32(u32::from(value.iter().all(|x| *x != 0))))
}

fn pop_v128(frame: &mut Frame) -> Result<[u8; 16], Trap> {
    let Value::V128(value) = frame.pop()? else {
        return Err(type_trap());
    };
    Ok(value)
}
fn address(base: u64, arg: MemoryArgument) -> Result<usize, Trap> {
    usize::try_from(
        base.checked_add(arg.offset)
            .ok_or(Trap::MemoryOutOfBounds)?,
    )
    .map_err(|_| Trap::MemoryOutOfBounds)
}
fn pop_address(frame: &mut Frame, index_type: IndexType) -> Result<u64, Trap> {
    match index_type {
        IndexType::I32 => frame.pop_i32().map(u64::from),
        IndexType::I64 => frame.pop_i64(),
    }
}
fn checked_lane<const N: usize>(bytes: [u8; 16], width: usize) -> [[u8; 8]; N] {
    core::array::from_fn(|i| {
        let mut out = [0; 8];
        out[..width].copy_from_slice(&bytes[i * width..i * width + width]);
        out
    })
}
fn u16_lanes(v: [u8; 16]) -> [u16; 8] {
    checked_lane::<8>(v, 2).map(|x| u16::from_le_bytes(x[..2].try_into().unwrap_or([0; 2])))
}
fn u32_lanes(v: [u8; 16]) -> [u32; 4] {
    checked_lane::<4>(v, 4).map(|x| u32::from_le_bytes(x[..4].try_into().unwrap_or([0; 4])))
}
fn u64_lanes(v: [u8; 16]) -> [u64; 2] {
    checked_lane::<2>(v, 8).map(u64::from_le_bytes)
}
fn from_u16_lanes(v: [u16; 8]) -> [u8; 16] {
    let mut out = [0; 16];
    for (i, x) in v.iter().enumerate() {
        out[i * 2..i * 2 + 2].copy_from_slice(&x.to_le_bytes());
    }
    out
}
fn from_u32_lanes(v: [u32; 4]) -> [u8; 16] {
    let mut out = [0; 16];
    for (i, x) in v.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes());
    }
    out
}
fn from_u64_lanes(v: [u64; 2]) -> [u8; 16] {
    let mut out = [0; 16];
    for (i, x) in v.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&x.to_le_bytes());
    }
    out
}
fn signed_i8(v: u8) -> i8 {
    i8::from_ne_bytes([v])
}
fn i8_bits(v: i8) -> u8 {
    u8::from_ne_bytes(v.to_ne_bytes())
}
fn signed_i16(v: u16) -> i16 {
    i16::from_ne_bytes(v.to_ne_bytes())
}
fn i16_bits(v: i16) -> u16 {
    u16::from_ne_bytes(v.to_ne_bytes())
}
fn signed_i32(v: u32) -> i32 {
    i32::from_ne_bytes(v.to_ne_bytes())
}
fn i32_bits(v: i32) -> u32 {
    u32::from_ne_bytes(v.to_ne_bytes())
}
fn signed_i64(v: u64) -> i64 {
    i64::from_ne_bytes(v.to_ne_bytes())
}
fn i64_bits(v: i64) -> u64 {
    u64::from_ne_bytes(v.to_ne_bytes())
}
const fn bool_byte(v: bool) -> u8 {
    if v { u8::MAX } else { 0 }
}
const fn bool_u16(v: bool) -> u16 {
    if v { u16::MAX } else { 0 }
}
const fn bool_u32(v: bool) -> u32 {
    if v { u32::MAX } else { 0 }
}
const fn bool_u64(v: bool) -> u64 {
    if v { u64::MAX } else { 0 }
}
fn type_trap() -> Trap {
    Trap::Host("validated SIMD operand type mismatch".into())
}
