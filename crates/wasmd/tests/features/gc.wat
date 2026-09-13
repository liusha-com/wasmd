(module
  (type $empty (struct))
  (func (export "probe")
    (drop (struct.new_default $empty))))
