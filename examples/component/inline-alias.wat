(component
  (component $provider
    (core module $m
      (global $counter (mut i32) (i32.const 0))
      (func (export "next") (result i32)
        global.get $counter
        i32.const 1
        i32.add
        global.set $counter
        global.get $counter))
    (core instance $i (instantiate $m))
    (func (export "next") (result u32) (canon lift (core func $i "next"))))
  (component $adapter
    (import "provider" (instance $provider
      (export "next" (func (result u32)))))
    (export "direct" (func $provider "next"))
    (core func $next (canon lower (func $provider "next")))
    (core module $m
      (import "host" "next" (func $next (result i32)))
      (func (export "wrapped") (result i32) call $next))
    (core instance $i (instantiate $m
      (with "host" (instance (export "next" (func $next))))))
    (func (export "wrapped") (result u32)
      (canon lift (core func $i "wrapped"))))
  (instance $provider (instantiate $provider))
  (instance $adapter (instantiate $adapter
    (with "provider" (instance $provider))))
  (func (export "direct") (alias export $adapter "direct"))
  (func (export "wrapped") (alias export $adapter "wrapped")))
