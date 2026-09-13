(module
  (func $target)
  (func (export "probe")
    (return_call $target)))
