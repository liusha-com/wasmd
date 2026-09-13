(module
  (memory $first 1)
  (memory $second 1)
  (func (export "probe")
    (drop (memory.size $second))))
