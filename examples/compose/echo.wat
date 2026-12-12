;; Wasmd's Preview 1 HTTP adapter gives each request a private /exchange on fd 3.
;; The named history volume mounted on /data is fd 4.
(module
  (import "wasi_snapshot_preview1" "path_open"
    (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_close" (func $close (param i32) (result i32)))
  (memory (export "memory") 1 1)

  (data (i32.const 128) "request.json")
  (data (i32.const 144) "response.json")
  (data (i32.const 160) "index.html")
  (data (i32.const 176) "requests.log")
  (data (i32.const 192) "echoed request\0a")
  ;; Check the method and path in the adapter's compact request envelope, before query and headers.
  (data (i32.const 224) "{\"method\":\"GET\",\"path\":\"/\",")
  (data (i32.const 288) "{\"method\":\"POST\",\"path\":\"/echo\",")
  (data (i32.const 352) "{\"method\":\"GET\",\"path\":\"/echo\",")
  (data (i32.const 416) "{\"status\":200,\"headers\":{\"Content-Type\":\"text/html; charset=utf-8\"},\"body_file\":\"index.html\"}")
  (data (i32.const 576) "{\"status\":200,\"headers\":{\"Content-Type\":\"text/plain; charset=utf-8\",\"X-Content-Type-Options\":\"nosniff\"},\"body_file\":\"request.body\"}")
  (data (i32.const 736) "{\"status\":405,\"headers\":{\"Allow\":\"POST\",\"Content-Type\":\"text/plain; charset=utf-8\"},\"body_file\":\"usage.txt\"}")
  (data (i32.const 864) "{\"status\":404}")
  (data (i32.const 896) "usage.txt")
  (data (i32.const 928) "Send a POST request to /echo with a message in the request body.\0a")
  (data (i32.const 1024)
    "<!doctype html>\0a"
    "<html lang=\"en\"><head>\0a"
    "<meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\0a"
    "<link rel=\"icon\" href=\"data:,\"><title>Wasmd Echo</title>\0a"
    "<style>\0a"
    "*{box-sizing:border-box}body{margin:0;background:#f3f5f8;color:#18283d;font:16px/1.55 Inter,system-ui,sans-serif}\0a"
    "main{max-width:46rem;margin:clamp(2rem,8vh,6rem) auto;padding:0 1.25rem}\0a"
    "h1{font-size:clamp(2.2rem,7vw,3.8rem);line-height:1.06;margin:0 0 1rem;letter-spacing:-.04em}\0a"
    "p{margin:0 0 1.5rem}form,section{padding:clamp(1rem,4vw,1.75rem);border:1px solid #c9d3df;border-radius:12px;background:#fff}\0a"
    "label,h2{display:block;margin:0 0 .65rem;font-weight:650;font-size:1.1rem}\0a"
    "textarea,pre,code{font-family:'IBM Plex Mono',ui-monospace,monospace}textarea{display:block;width:100%;min-height:5.5rem;resize:vertical;padding:.75rem;border:1px solid #8598ad;border-radius:6px;font-size:1rem}\0a"
    "button{margin-top:1rem;padding:.65rem 1.2rem;border:0;border-radius:6px;background:#12566b;color:#fff;font:inherit;font-weight:650;cursor:pointer}\0a"
    "button:disabled{opacity:.65}button:focus-visible,textarea:focus-visible{outline:3px solid #007a9f;outline-offset:3px}\0a"
    "section{margin-top:1rem;background:#132c38;color:#fff}pre{color:#c3f3df;white-space:pre-wrap;overflow-wrap:anywhere;margin:0}\0a"
    "#status{display:block;margin:.25rem 0 .7rem;color:#c8d7de;font-size:.9rem}\0a"
    "</style></head><body><main>\0a"
    "<h1>Wasmd Echo</h1>\0a"
    "<p>The gateway forwards your message to <code>catalog:8137</code> on the private Compose network. The backend sends the message back.</p>\0a"
    "<form id=\"form\" method=\"post\" action=\"/echo\" enctype=\"text/plain\"><label for=\"message\">Message</label><textarea id=\"message\" name=\"message\" rows=\"3\">Hello from Wasmd!</textarea><button type=\"submit\">Send to /echo</button></form>\0a"
    "<section aria-live=\"polite\"><h2>Backend response</h2><span id=\"status\">Waiting for a request.</span><pre id=\"reply\"></pre></section>\0a"
    "<script>\0a"
    "const form=document.getElementById('form'),button=form.querySelector('button');\0a"
    "const statusLine=document.getElementById('status'),reply=document.getElementById('reply');\0a"
    "form.addEventListener('submit',async event=>{\0a"
    "  event.preventDefault();button.disabled=true;statusLine.textContent='Sending...';reply.textContent='';\0a"
    "  try{\0a"
    "    const response=await fetch('/echo',{method:'POST',headers:{'Content-Type':'text/plain; charset=utf-8'},body:document.getElementById('message').value});\0a"
    "    statusLine.textContent='HTTP '+response.status;reply.textContent=await response.text();\0a"
    "  }catch(error){statusLine.textContent='Request failed';reply.textContent=String(error);}\0a"
    "  finally{button.disabled=false;}\0a"
    "});\0a"
    "</script></main></body></html>\0a")

  (func $length (param $text i32) (result i32)
    (local $len i32)
    (block $end (loop $next
      (br_if $end (i32.eqz (i32.load8_u (i32.add (local.get $text) (local.get $len)))))
      (local.set $len (i32.add (local.get $len) (i32.const 1))) (br $next)))
    (local.get $len))

  (func $write-text (param $fd i32) (param $text i32)
    (i32.store (i32.const 8) (local.get $text))
    (i32.store (i32.const 12) (call $length (local.get $text)))
    (if (call $write (local.get $fd) (i32.const 8) (i32.const 1) (i32.const 16)) (then unreachable))
    (if (i32.ne (i32.load (i32.const 16)) (i32.load (i32.const 12))) (then unreachable)))

  (func $write-file (param $dir i32) (param $name i32) (param $text i32) (param $append i32)
    (if (call $open (local.get $dir) (i32.const 0) (local.get $name) (call $length (local.get $name))
         (i32.const 1) (i64.const 64) (i64.const 0) (local.get $append) (i32.const 0)) (then unreachable))
    (call $write-text (i32.load (i32.const 0)) (local.get $text))
    (drop (call $close (i32.load (i32.const 0)))))

  (func $starts-with (param $expected i32) (result i32)
    (local $i i32) (local $ch i32)
    (loop $next
      (local.set $ch (i32.load8_u (i32.add (local.get $expected) (local.get $i))))
      (if (i32.eqz (local.get $ch)) (then (return (i32.const 1))))
      (if (i32.ne (local.get $ch) (i32.load8_u (i32.add (i32.const 32) (local.get $i))))
          (then (return (i32.const 0))))
      (local.set $i (i32.add (local.get $i) (i32.const 1))) (br $next))
    unreachable)

  (func (export "_start") (local $response i32)
    (if (call $open (i32.const 3) (i32.const 0) (i32.const 128) (i32.const 12)
         (i32.const 0) (i64.const 2) (i64.const 0) (i32.const 0) (i32.const 0)) (then unreachable))
    (i32.store (i32.const 8) (i32.const 32))
    (i32.store (i32.const 12) (i32.const 64))
    (if (call $read (i32.load (i32.const 0)) (i32.const 8) (i32.const 1) (i32.const 16)) (then unreachable))
    (drop (call $close (i32.load (i32.const 0))))
    (local.set $response (i32.const 864))
    (if (call $starts-with (i32.const 224)) (then
      (call $write-file (i32.const 3) (i32.const 160) (i32.const 1024) (i32.const 0))
      (local.set $response (i32.const 416))))
    (if (call $starts-with (i32.const 288)) (then
      (call $write-file (i32.const 4) (i32.const 176) (i32.const 192) (i32.const 1))
      (call $write-text (i32.const 1) (i32.const 192))
      (local.set $response (i32.const 576))))
    (if (call $starts-with (i32.const 352)) (then
      (call $write-file (i32.const 3) (i32.const 896) (i32.const 928) (i32.const 0))
      (local.set $response (i32.const 736))))
    (call $write-file (i32.const 3) (i32.const 144) (local.get $response) (i32.const 0))))
