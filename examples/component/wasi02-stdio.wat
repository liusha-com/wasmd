;; Minimal standard WASI 0.2 stdio resource projection.
(component
  (import "wasi:io/streams@0.2.12" (instance $streams
    (export "input-stream" (type $input-stream (sub resource)))
    (export "output-stream" (type $output-stream (sub resource)))))
  (alias export $streams "input-stream" (type $input-stream))
  (alias export $streams "output-stream" (type $output-stream))

  (import "wasi:cli/stdin@0.2.12" (instance $stdin
    (export "get-stdin" (func (result (own $input-stream))))))
  (import "wasi:cli/stdout@0.2.12" (instance $stdout
    (export "get-stdout" (func (result (own $output-stream))))))
  (import "wasi:cli/stderr@0.2.12" (instance $stderr
    (export "get-stderr" (func (result (own $output-stream))))))

  (alias export $stdin "get-stdin" (func $get-stdin))
  (alias export $stdout "get-stdout" (func $get-stdout))
  (alias export $stderr "get-stderr" (func $get-stderr))
  (export "get-stdin" (func $get-stdin))
  (export "get-stdout" (func $get-stdout))
  (export "get-stderr" (func $get-stderr)))
