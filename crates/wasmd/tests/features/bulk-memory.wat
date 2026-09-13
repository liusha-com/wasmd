(module
  (memory 1)
  (data $payload "x")
  (func (export "probe")
    (memory.init $payload (i32.const 0) (i32.const 0) (i32.const 0))
    (data.drop $payload)))
