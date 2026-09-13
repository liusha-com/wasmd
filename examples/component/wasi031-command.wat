;; Standard asynchronous WASI 0.3.1 command; returns result::ok.
(component
  (type $result (result))
  (canon task.return (result $result) (core func $return))
  (core module $m
    (import "" "return" (func $return (param i32)))
    (func (export "run") (call $return (i32.const 0))))
  (core instance $i (instantiate $m (with "" (instance (export "return" (func $return))))))
  (func $run async (result $result) (canon lift (core func $i "run") async))
  (instance $command (export "run" (func $run)))
  (export "wasi:cli/run@0.3.1" (instance $command)))
