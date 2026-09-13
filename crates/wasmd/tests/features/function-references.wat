(module
  (type $signature (func))
  (func $target (export "target") (type $signature))
  (func (export "probe")
    (call_ref $signature (ref.func $target))))
