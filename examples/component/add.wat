(component
  (core module $math
    (func (export "add") (param i32 i32) (result i32)
      local.get 0
      local.get 1
      i32.add))

  (core instance $math-instance (instantiate $math))
  (alias core export $math-instance "add" (core func $core-add))

  (type $add-type
    (func (param "left" u32) (param "right" u32) (result u32)))
  (func $add (type $add-type) (canon lift (core func $core-add)))
  (export "add" (func $add)))
