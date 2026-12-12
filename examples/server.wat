;; Build with wasm-tools parse examples/server.wat -o examples/server.wasm
;; Run with wasmd run examples/server.wasm, then open http://localhost:8080/
(component
  (import "wasi:http/types@0.3.3" (instance $types
    (export "request" (type $req (sub resource)))
    (export "response" (type $resp (sub resource)))
    (export "fields" (type $fields (sub resource)))
    (type $he (variant (case "invalid-syntax") (case "forbidden") (case "immutable")
      (case "size-exceeded") (case "other" (option string))))
    (export "header-error" (type $header-error (eq $he)))
    (type $d (record (field "rcode" (option string)) (field "info-code" (option u16))))
    (export "DNS-error-payload" (type $dns (eq $d)))
    (type $t (record (field "alert-id" (option u8)) (field "alert-message" (option string))))
    (export "TLS-alert-received-payload" (type $tls (eq $t)))
    (type $s (record (field "field-name" (option string)) (field "field-size" (option u32))))
    (export "field-size-payload" (type $size (eq $s)))
    (type $e (variant
      (case "DNS-timeout") (case "DNS-error" $dns) (case "destination-not-found")
      (case "destination-unavailable") (case "destination-IP-prohibited")
      (case "destination-IP-unroutable") (case "connection-refused")
      (case "connection-terminated") (case "connection-timeout") (case "connection-read-timeout")
      (case "connection-write-timeout") (case "connection-limit-reached")
      (case "TLS-protocol-error") (case "TLS-certificate-error") (case "TLS-alert-received" $tls)
      (case "HTTP-request-denied") (case "HTTP-request-length-required")
      (case "HTTP-request-body-size" (option u64)) (case "HTTP-request-method-invalid")
      (case "HTTP-request-URI-invalid") (case "HTTP-request-URI-too-long")
      (case "HTTP-request-header-section-size" (option u32)) (case "HTTP-request-header-size" (option $size))
      (case "HTTP-request-trailer-section-size" (option u32)) (case "HTTP-request-trailer-size" $size)
      (case "HTTP-response-incomplete") (case "HTTP-response-header-section-size" (option u32))
      (case "HTTP-response-header-size" $size) (case "HTTP-response-body-size" (option u64))
      (case "HTTP-response-trailer-section-size" (option u32)) (case "HTTP-response-trailer-size" $size)
      (case "HTTP-response-transfer-coding" (option string)) (case "HTTP-response-content-coding" (option string))
      (case "HTTP-response-timeout") (case "HTTP-upgrade-failed") (case "HTTP-protocol-error")
      (case "loop-detected") (case "configuration-error") (case "internal-error" (option string))))
    (export "error-code" (type $error (eq $e)))
    (export "[method]request.get-path-with-query" (func (param "self" (borrow $req))
      (result (option string))))
    (export "[static]fields.from-list" (func (param "entries" (list (tuple string (list u8))))
      (result (result (own $fields) (error $header-error)))))
    (export "[static]response.new" (func (param "headers" (own $fields))
      (param "contents" (option (stream u8)))
      (param "trailers" (future (result (option (own $fields)) (error $error))))
      (result (tuple (own $resp) (future (result (error $error)))))))
    (export "[method]response.set-status-code" (func (param "self" (borrow $resp))
      (param "status-code" u16) (result (result))))))
  (alias export $types "request" (type $request))
  (alias export $types "response" (type $response))
  (alias export $types "fields" (type $fields))
  (alias export $types "error-code" (type $error))
  (type $body (stream u8))
  (type $trailers (future (result (option (own $fields)) (error $error))))
  (type $sent (future (result (error $error))))

  ;; One fresh instance per request. Reserve the first 4 KiB for literals and ABI results.
  (core module $storage
    (memory (export "mem") 1)
    (func (export "realloc") (param i32 i32 i32) (param $size i32) (result i32)
      (if (i32.gt_u (local.get $size) (i32.const 61440)) (then unreachable))
      (i32.const 4096)))
  (core instance $mem (instantiate $storage))
  (core func $path (canon lower (func $types "[method]request.get-path-with-query")
    (memory (core memory $mem "mem")) (realloc (core func $mem "realloc"))))
  (core func $drop-request (canon resource.drop $request))
  (core func $headers (canon lower (func $types "[static]fields.from-list")
    (memory (core memory $mem "mem")) (realloc (core func $mem "realloc"))))
  (core func $new-body (canon stream.new $body))
  (core func $write (canon stream.write $body async (memory (core memory $mem "mem"))))
  (core func $new-trailers (canon future.new $trailers))
  (core func $finish (canon future.write $trailers async (memory (core memory $mem "mem"))))
  (core func $respond (canon lower (func $types "[static]response.new")
    (memory (core memory $mem "mem"))))
  (core func $status (canon lower (func $types "[method]response.set-status-code")))
  (core func $drop-sent (canon future.drop-readable $sent))

  (core module $app
    (import "" "mem" (memory 1))
    (import "" "path" (func $path (param i32 i32)))
    (import "" "drop-request" (func $drop-request (param i32)))
    (import "" "headers" (func $headers (param i32 i32 i32)))
    (import "" "new-body" (func $new-body (result i64)))
    (import "" "write" (func $write (param i32 i32 i32) (result i32)))
    (import "" "new-trailers" (func $new-trailers (result i64)))
    (import "" "finish" (func $finish (param i32 i32) (result i32)))
    (import "" "respond" (func $respond (param i32 i32 i32 i32 i32)))
    (import "" "status" (func $status (param i32 i32) (result i32)))
    (import "" "drop-sent" (func $drop-sent (param i32)))

    (data (i32.const 128) "content-type")
    (data (i32.const 144) "text/html; charset=utf-8")
    (data (i32.const 176) "application/json")
    (data (i32.const 200) "/")
    (data (i32.const 208) "/health")
    (data (i32.const 224) "{\"status\":\"ok\"}\0a")
    (data (i32.const 256) "{\"error\":\"not found\"}\0a")
    (data (i32.const 320)
      "<!doctype html>\0a"
      "<html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\0a"
      "<title>Hello from Wasmd!</title>\0a"
      "<style>\0a"
      "body{margin:0;background:#f5f6f0;color:#153b32;font:16px/1.5 system-ui,sans-serif}\0a"
      "main{max-width:40rem;margin:19vh auto;padding:0 7vw}\0a"
      "small{font-weight:650;letter-spacing:.1em}small:before{content:'';display:inline-block;width:.65rem;height:.65rem;border-radius:50%;background:#159759;margin-right:.6rem}\0a"
      "h1{font-size:clamp(2.4rem,7vw,4rem);letter-spacing:-.05em;line-height:1.1;margin:1.5rem 0}\0a"
      "p{font-size:1.15rem;margin-bottom:2rem}a{color:inherit;text-underline-offset:.3em}\0a"
      "</style>\0a"
      "<main><small>WASI HTTP / 0.3.3</small>\0a"
      "<h1>Hello from Wasmd!</h1>\0a"
      "<p>This page is served by <code>server.wasm</code>.</p>\0a"
      "<a href=\"/health\">Check server health &rarr;</a></main></html>\0a")

    (func $len (param $p i32) (result i32) (local $n i32)
      (loop $scan
        (if (i32.load8_u (i32.add (local.get $p) (local.get $n))) (then
          (local.set $n (i32.add (local.get $n) (i32.const 1))) (br $scan))))
      (local.get $n))
    ;; Match an exact path followed by an optional query string.
    (func $matches (param $p i32) (param $n i32) (param $route i32) (result i32)
      (loop $compare
        (if (i32.eqz (i32.load8_u (local.get $route))) (then
          (if (i32.eqz (local.get $n)) (then (return (i32.const 1))))
          (return (i32.eq (i32.load8_u (local.get $p)) (i32.const 63)))))
        (if (i32.eqz (local.get $n)) (then (return (i32.const 0))))
        (if (i32.ne (i32.load8_u (local.get $p)) (i32.load8_u (local.get $route)))
          (then (return (i32.const 0))))
        (local.set $p (i32.add (local.get $p) (i32.const 1)))
        (local.set $n (i32.sub (local.get $n) (i32.const 1)))
        (local.set $route (i32.add (local.get $route) (i32.const 1)))
        (br $compare))
      unreachable)
    (func $writer (param $pair i64) (result i32)
      (i32.wrap_i64 (i64.shr_u (local.get $pair) (i64.const 32))))
    (func $reply (param $code i32) (param $mime i32) (param $data i32) (result i32)
      (local $body i64) (local $trailers i64) (local $response i32)
      ;; A single content-type header. The result at 48 holds either fields or a header error.
      (i32.store (i32.const 32) (i32.const 128))
      (i32.store (i32.const 36) (i32.const 12))
      (i32.store (i32.const 40) (local.get $mime))
      (i32.store (i32.const 44) (call $len (local.get $mime)))
      (call $headers (i32.const 32) (i32.const 1) (i32.const 48))
      (if (i32.load8_u (i32.const 48)) (then unreachable))
      ;; The host drains the pending body write after handle returns. The zeroed
      ;; result at 64 encodes ok(none) for the trailers future.
      (local.set $body (call $new-body))
      (drop (call $write (call $writer (local.get $body)) (local.get $data) (call $len (local.get $data))))
      (local.set $trailers (call $new-trailers))
      (drop (call $finish (call $writer (local.get $trailers)) (i32.const 64)))
      (call $respond (i32.load (i32.const 52)) (i32.const 1) (i32.wrap_i64 (local.get $body))
        (i32.wrap_i64 (local.get $trailers)) (i32.const 96))
      (local.set $response (i32.load (i32.const 96)))
      (call $drop-sent (i32.load (i32.const 100)))
      (if (call $status (local.get $response) (local.get $code)) (then unreachable))
      ;; The error variant contains u64 values, so the result payload is 8-byte aligned.
      (i32.store (i32.const 8) (local.get $response))
      (i32.const 0))

    (func (export "handle") (param $request i32) (result i32)
      (local $p i32) (local $n i32)
      (call $path (local.get $request) (i32.const 16))
      (call $drop-request (local.get $request))
      (local.set $p (i32.load (i32.const 20)))
      (local.set $n (i32.load (i32.const 24)))
      (if (call $matches (local.get $p) (local.get $n) (i32.const 200)) (then
        (return (call $reply (i32.const 200) (i32.const 144) (i32.const 320)))))
      (if (call $matches (local.get $p) (local.get $n) (i32.const 208)) (then
        (return (call $reply (i32.const 200) (i32.const 176) (i32.const 224)))))
      (call $reply (i32.const 404) (i32.const 176) (i32.const 256))))

  (core instance $app (instantiate $app (with "" (instance
    (export "mem" (memory $mem "mem"))
    (export "path" (func $path)) (export "drop-request" (func $drop-request))
    (export "headers" (func $headers)) (export "new-body" (func $new-body))
    (export "write" (func $write)) (export "new-trailers" (func $new-trailers))
    (export "finish" (func $finish)) (export "respond" (func $respond))
    (export "status" (func $status)) (export "drop-sent" (func $drop-sent))))))
  (func $handle async (param "request" (own $request)) (result (result (own $response) (error $error)))
    (canon lift (core func $app "handle") (memory (core memory $mem "mem"))))
  (instance $service (export "handle" (func $handle)))
  (export "wasi:http/handler@0.3.3" (instance $service)))
