(component
  (import "wasi:sockets/network@0.2.12" (instance $network
    (export "network" (type $net (sub resource)))
    (type $e (enum "access-denied" "would-block" "invalid-state" "invalid-argument" "not-in-progress"))
    (export "error-code" (type $error (eq $e)))
    (type $family (enum "ipv4" "ipv6"))
    (export "ip-address-family" (type $af (eq $family)))
    (type $v4 (record (field "port" u16) (field "address" (tuple u8 u8 u8 u8))))
    (export "ipv4-socket-address" (type $ipv4 (eq $v4)))
    (type $addr (variant (case "ipv4" $ipv4)))
    (export "ip-socket-address" (type $address (eq $addr)))))
  (alias export $network "network" (type $network-type))
  (alias export $network "ip-address-family" (type $family))
  (alias export $network "ip-socket-address" (type $address))
  (alias export $network "error-code" (type $error))
  (import "wasi:sockets/instance-network@0.2.12" (instance $net
    (export "instance-network" (func (result (own $network-type))))))
  (import "wasi:sockets/ip-name-lookup@0.2.12" (instance $dns
    (export "resolve-address-stream" (type $stream (sub resource)))
    (type $ip (variant (case "ipv4" (tuple u8 u8 u8 u8)) (case "ipv6" (tuple u16 u16 u16 u16 u16 u16 u16 u16))))
    (export "ip-address" (type $ip-addr (eq $ip)))
    (export "resolve-addresses" (func (param "network" (borrow $network-type)) (param "name" string)
      (result (result (own $stream) (error $error)))))
    (export "[method]resolve-address-stream.resolve-next-address"
      (func (param "self" (borrow $stream)) (result (result (option $ip-addr) (error $error)))))))
  (import "wasi:io/poll@0.2.12" (instance $poll
    (export "pollable" (type $p (sub resource)))
    (export "[method]pollable.block" (func (param "self" (borrow $p))))))
  (alias export $poll "pollable" (type $pollable))
  (import "wasi:io/streams@0.2.12" (instance $streams
    (export "input-stream" (type $in (sub resource)))
    (export "output-stream" (type $out (sub resource)))
    (type $ioe (variant (case "closed")))
    (export "stream-error" (type $io (eq $ioe)))
    (export "[method]input-stream.blocking-read"
      (func (param "self" (borrow $in)) (param "len" u64) (result (result (list u8) (error $io)))))
    (export "[method]output-stream.blocking-write-and-flush"
      (func (param "self" (borrow $out)) (param "bytes" (list u8)) (result (result (error $io)))))))
  (alias export $streams "input-stream" (type $input))
  (alias export $streams "output-stream" (type $output))
  (import "wasi:sockets/tcp@0.2.12" (instance $tcp
    (export "tcp-socket" (type $socket (sub resource)))
    (export "[method]tcp-socket.start-connect"
      (func (param "self" (borrow $socket)) (param "network" (borrow $network-type))
        (param "remote-address" $address) (result (result (error $error)))))
    (export "[method]tcp-socket.subscribe"
      (func (param "self" (borrow $socket)) (result (own $pollable))))
    (export "[method]tcp-socket.finish-connect"
      (func (param "self" (borrow $socket)) (result (result (tuple (own $input) (own $output)) (error $error)))))))
  (alias export $tcp "tcp-socket" (type $socket))
  (import "wasi:sockets/tcp-create-socket@0.2.12" (instance $create
    (export "create-tcp-socket" (func (param "address-family" $family) (result (result (own $socket) (error $error)))))))
  (export "network" (func $net "instance-network"))
  (export "resolve" (func $dns "resolve-addresses"))
  (export "next" (func $dns "[method]resolve-address-stream.resolve-next-address"))
  (export "create" (func $create "create-tcp-socket"))
  (export "start" (func $tcp "[method]tcp-socket.start-connect"))
  (export "subscribe" (func $tcp "[method]tcp-socket.subscribe"))
  (export "block" (func $poll "[method]pollable.block"))
  (export "finish" (func $tcp "[method]tcp-socket.finish-connect"))
  (export "write" (func $streams "[method]output-stream.blocking-write-and-flush"))
  (export "read" (func $streams "[method]input-stream.blocking-read")))
