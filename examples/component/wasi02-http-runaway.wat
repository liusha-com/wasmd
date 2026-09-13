(component
  (import "wasi:http/types@0.2.12" (instance $types
    (export "incoming-request" (type $request (sub resource)))
    (export "response-outparam" (type $outparam (sub resource)))))
  (alias export $types "incoming-request" (type $request))
  (alias export $types "response-outparam" (type $outparam))
  (core module $module
    (func (export "handle") (param i32 i32)
      (loop $runaway (br $runaway))))
  (core instance $instance (instantiate $module))
  (alias core export $instance "handle" (core func $core-handle))
  (type $handler-type (func
    (param "request" (own $request))
    (param "response-out" (own $outparam))))
  (func $handle (type $handler-type) (canon lift (core func $core-handle)))
  (instance $handler (export "handle" (func $handle)))
  (export "wasi:http/incoming-handler@0.2.12" (instance $handler)))
