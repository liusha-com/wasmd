"""Numeric conversion without implicit integer truncation or borrowed buffers."""

from dataclasses import dataclass
from enum import IntEnum
import struct
from ._abi import CValue, U8


class ValType(IntEnum):
    I32 = 1
    I64 = 2
    F32 = 3
    F64 = 4


def integer(value, minimum, maximum, label):
    if type(value) is not int:
        raise TypeError(f"{label} must be an integer (not bool)")
    if not minimum <= value <= maximum:
        raise ValueError(f"{label} must be in {minimum}..{maximum}")
    return value


@dataclass(frozen=True)
class Value:
    """Exact numeric bits. Use for unsigned integer bits or NaN payload preservation."""

    kind: ValType
    bits: int

    def __post_init__(self):
        if not isinstance(self.kind, ValType):
            raise TypeError("kind must be ValType")
        integer(self.bits, 0, (1 << (32 if self.kind in (ValType.I32, ValType.F32) else 64)) - 1, "bits")

    @property
    def value(self):
        if self.kind in (ValType.I32, ValType.I64):
            width = 32 if self.kind == ValType.I32 else 64
            return self.bits - (1 << width) if self.bits & (1 << (width - 1)) else self.bits
        return struct.unpack("<f" if self.kind == ValType.F32 else "<d", self.bits.to_bytes(4 if self.kind == ValType.F32 else 8, "little"))[0]


def encode(kind, value):
    if isinstance(value, Value):
        if value.kind != kind:
            raise TypeError("Value kind does not match function signature")
        return CValue(kind, 0, value.bits)
    if kind in (ValType.I32, ValType.I64):
        width = 32 if kind == ValType.I32 else 64
        integer(value, -(1 << (width - 1)), (1 << (width - 1)) - 1, "numeric argument")
        bits = value & ((1 << width) - 1)
    else:
        if type(value) not in (int, float):
            raise TypeError("floating argument must be int or float (not bool)")
        bits = int.from_bytes(struct.pack("<f" if kind == ValType.F32 else "<d", value), "little")
    return CValue(kind, 0, bits)


def decode(value, expected):
    if value.reserved or value.tag != expected:
        raise RuntimeError("invalid numeric value returned by native ABI")
    return Value(expected, value.bits)


def data_buffer(data, limit=16 * 1024 * 1024):
    if not isinstance(data, (bytes, bytearray)):
        raise TypeError("data must be bytes or bytearray")
    if len(data) > limit:
        raise ValueError(f"data exceeds {limit} bytes")
    # Private owned copy; no mutable user buffer remains borrowed during native work.
    data = bytes(data)
    return (U8 * len(data)).from_buffer_copy(data)


def name_buffer(name):
    if not isinstance(name, str):
        raise TypeError("export/import name must be str")
    if len(name) > 4096:
        raise ValueError("name exceeds 4096 UTF-8 bytes")
    return data_buffer(name.encode("utf-8"), 4096)


def types(sequence):
    if not isinstance(sequence, (tuple, list)) or len(sequence) > 256:
        raise ValueError("types must be a tuple/list of at most 256 ValType entries")
    if any(not isinstance(item, ValType) for item in sequence):
        raise TypeError("signature entries must be ValType")
    return tuple(sequence)
