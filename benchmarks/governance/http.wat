(module
 (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
 (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
 (import "wasi_snapshot_preview1" "fd_close" (func $close (param i32) (result i32)))
 (memory (export "memory") 1 1)
 (data (i32.const 128) "response.json")
 (data (i32.const 160) "{\22status\22:200,\22body_file\22:\22request.body\22}")
 (func (export "_start")
  i32.const 3 i32.const 0 i32.const 128 i32.const 13 i32.const 1
  i64.const 64 i64.const 0 i32.const 0 i32.const 0 call $open if unreachable end
  i32.const 8 i32.const 160 i32.store
  i32.const 12 i32.const 41 i32.store
  i32.const 0 i32.load i32.const 8 i32.const 1 i32.const 16 call $write if unreachable end
  i32.const 0 i32.load call $close drop))
