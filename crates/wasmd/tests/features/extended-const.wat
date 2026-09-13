(module
  (global $answer i32 (i32.add (i32.const 20) (i32.const 22)))
  (func (export "probe")
    (drop (global.get $answer))))
