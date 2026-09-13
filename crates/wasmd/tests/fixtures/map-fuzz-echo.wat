(component
  (core module $m
    (memory (export "memory") 1 1)
    (global $heap (mut i32) (i32.const 1024))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) (local $p i32)
      global.get $heap local.get 2 i32.const 1 i32.sub i32.add
      i32.const 0 local.get 2 i32.sub i32.and local.tee $p
      local.get 3 i32.add global.set $heap local.get $p)
    (func (export "echo") (param i32 i32) (result i32)
      i32.const 0 local.get 0 i32.store
      i32.const 4 local.get 1 i32.store i32.const 0)
    (func (export "post") (param i32) i32.const 1024 global.set $heap))
  (core instance $i (instantiate $m))
  (func (export "echo") (param "x" (map string (list u8))) (result (map string (list u8)))
    (canon lift (core func $i "echo") (memory (core memory $i "memory"))
      (realloc (core func $i "realloc")) (post-return (core func $i "post")))))
