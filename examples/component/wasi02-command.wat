;; Minimal standard WASI 0.2 command component.
;; `wasmd run examples/component/wasi02-command.wat` discovers and invokes
;; `wasi:cli/run@0.2.12#run` without requiring --wasi-02 or --invoke.
(component
  (core module $command-core
    (func (export "run") (result i32)
      ;; Canonical ABI discriminant for result::ok.
      i32.const 0))
  (core instance $command-instance (instantiate $command-core))
  (alias core export $command-instance "run" (core func $core-run))
  (type $run-result (result))
  (type $run-type (func (result $run-result)))
  (func $run (type $run-type) (canon lift (core func $core-run)))
  (instance $run-interface
    (export "run" (func $run)))
  (export "wasi:cli/run@0.2.12" (instance $run-interface)))
