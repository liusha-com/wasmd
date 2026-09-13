(component
  (component $math
    (core module $math-core
      (func (export "add") (param i32 i32) (result i32)
        local.get 0
        local.get 1
        i32.add))

    (core instance $math-core-instance (instantiate $math-core))
    (alias core export $math-core-instance "add" (core func $core-add))
    (type $add-type
      (func (param "left" u32) (param "right" u32) (result u32)))
    (func $add (type $add-type) (canon lift (core func $core-add)))
    (export "add" (func $add)))

  (instance $math-instance (instantiate $math))
  (alias export $math-instance "add" (func $add))
  (export "add" (func $add)))
