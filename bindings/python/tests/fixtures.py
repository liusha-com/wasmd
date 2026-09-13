"""Small hand-encoded Core fixtures; no compiler or third-party Python dependency."""


def leb(value):
    result = bytearray()
    while value >= 128:
        result.append((value & 127) | 128)
        value >>= 7
    result.append(value)
    return bytes(result)


def section(kind, data):
    return bytes([kind]) + leb(len(data)) + data


def module(params=(), results=(0x7F,), body=b"\x41\x2a", *, host=False, memory=False, start=False, name="run"):
    data = b"\0asm\x01\0\0\0"
    signature = b"\x01\x60" + leb(len(params)) + bytes(params) + leb(len(results)) + bytes(results)
    data += section(1, signature)
    if host:
        data += section(2, b"\x01\x01h\x01f\x00\x00")
    data += section(3, b"\x01\x00")
    if memory:
        data += section(5, b"\x01\x01\x01\x02")
    encoded = name.encode("utf-8")
    exports = leb(2 if memory else 1) + leb(len(encoded)) + encoded + bytes([0, int(host)])
    if memory:
        exports += b"\x01m\x02\x00"
    data += section(7, exports)
    if start:
        data += section(8, bytes([int(host)]))
    code = b"\x00" + body + b"\x0b"
    return data + section(10, b"\x01" + leb(len(code)) + code)


HELLO = module(name="answer")
HOST = module((0x7E,), (0x7E,), b"\x20\x00\x10\x00", host=True, memory=True)
VOID = module((), (), b"\x10\x00", host=True)
