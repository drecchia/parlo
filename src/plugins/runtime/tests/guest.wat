;; A plugin that does what plugins must not. The letter after the first "@" of
;; a call says what:
;;
;;   k  answers                       h  calls the host, answers what it said
;;   t  traps                         l  answers, then calls the host
;;   s  runs for ever                 b  answers, calls the host, then traps
;;   g  takes memory for ever         m  calls what no Parlo has
;;
;;   r  has the host return random bytes for ever, 64 KiB at a time
;;   n  the same, once, 1 MiB
;;   w  writes a thousand lines into its log, then answers
;;   y  answers, then gives way for ever without waiting
;;   f  answers, then waits for something that never comes
;;   c  works for some 50 ms, then answers
;;   z  calls the host with a request of 100 KB, answers what it said
;;   j  makes 5,000 waitable sets, then answers
(component
  (import "parlo:plugin/media@0.0.1" (instance $media
    (export "ensure-local" (func async
      (param "request" string) (result (result string (error string)))))))
  (import "parlo:plugin/later@0.0.1" (instance $later
    (export "anything" (func))))

  (import "parlo:plugin/host@0.0.1" (instance $host
    (export "log" (func (param "level" string) (param "text" string)))))
  (import "wasi:random/random@0.2.0" (instance $random
    (export "get-random-bytes" (func (param "len" u64) (result (list u8))))))

  (core module $Memory
    (memory (export "memory") 32)
    (global $free (mut i32) (i32.const 65536))
    (func (export "forget") (global.set $free (i32.const 65536)))
    ;; Nothing else is given back: a test's instance does not live long.
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $at i32)
      (local.set $at (global.get $free))
      (global.set $free (i32.and
        (i32.add (i32.add (local.get $at) (local.get 3)) (i32.const 7))
        (i32.const -8)))
      (local.get $at)))
  (core instance $memory (instantiate $Memory))

  (core func $ensure-local (canon lower (func $media "ensure-local")
    async (memory (core memory $memory "memory")) (realloc (core func $memory "realloc"))))
  (core func $anything (canon lower (func $later "anything")))
  (core func $log (canon lower (func $host "log") (memory (core memory $memory "memory"))))
  (core func $random-bytes (canon lower (func $random "get-random-bytes")
    (memory (core memory $memory "memory")) (realloc (core func $memory "realloc"))))
  (core func $task.return (canon task.return
    (result (result string (error string))) (memory (core memory $memory "memory"))))
  (core func $set.new (canon waitable-set.new))
  (core func $join (canon waitable.join))
  (core func $subtask.drop (canon subtask.drop))

  (core module $Main
    (import "host" "memory" (memory 1))
    (import "host" "realloc" (func $realloc (param i32 i32 i32 i32) (result i32)))
    (import "host" "ensure-local" (func $ensure-local (param i32 i32 i32) (result i32)))
    (import "host" "anything" (func $anything))
    (import "host" "forget" (func $forget))
    (import "host" "log" (func $log (param i32 i32 i32 i32)))
    (import "host" "random-bytes" (func $random-bytes (param i64 i32)))
    (import "host" "task.return" (func $task.return (param i32 i32 i32)))
    (import "host" "set.new" (func $set.new (result i32)))
    (import "host" "join" (func $join (param i32 i32)))
    (import "host" "subtask.drop" (func $subtask.drop (param i32)))
    (data (i32.const 0) "null{}")

    (func $letter (param $at i32) (param $end i32) (result i32)
      (loop $next
        (if (i32.ge_u (local.get $at) (local.get $end)) (then (return (i32.const 0))))
        (if (i32.eq (i32.load8_u (local.get $at)) (i32.const 64)) ;; "@"
          (then (return (i32.load8_u offset=1 (local.get $at)))))
        (local.set $at (i32.add (local.get $at) (i32.const 1)))
        (br $next))
      (unreachable))

    (func $answer (call $task.return (i32.const 0) (i32.const 0) (i32.const 4)))

    ;; The letter and the place of the result, by the call's number.
    (func $slot (param $subtask i32) (result i32)
      (i32.add (i32.const 1024) (i32.mul (local.get $subtask) (i32.const 8))))

    (func (export "dispatch") (param i32 i32 i32 i32) (result i32)
      (local $letter i32) (local $result i32) (local $status i32)
      (local $subtask i32) (local $set i32) (local $count i32) (local $length i32)
      (local.set $letter (call $letter
        (local.get 2) (i32.add (local.get 2) (local.get 3))))
      (if (i32.eq (local.get $letter) (i32.const 107)) ;; k
        (then (call $answer) (return (i32.const 0))))
      (if (i32.eq (local.get $letter) (i32.const 116)) (then (unreachable))) ;; t
      (if (i32.eq (local.get $letter) (i32.const 115)) ;; s
        (then (loop $for-ever (br $for-ever))))
      (if (i32.eq (local.get $letter) (i32.const 103)) ;; g
        (then (loop $more (drop (memory.grow (i32.const 16))) (br $more))))
      (if (i32.eq (local.get $letter) (i32.const 109)) ;; m
        (then (call $anything) (call $answer) (return (i32.const 0))))

      (if (i32.eq (local.get $letter) (i32.const 114)) ;; r
        (then (loop $for-ever
          (call $forget)
          (call $random-bytes (i64.const 65536) (i32.const 512))
          (br $for-ever))))
      (if (i32.eq (local.get $letter) (i32.const 110)) ;; n
        (then
          (call $random-bytes (i64.const 1048576) (i32.const 512))
          (call $answer) (return (i32.const 0))))
      (if (i32.eq (local.get $letter) (i32.const 119)) ;; w
        (then
          (local.set $count (i32.const 1000))
          (loop $more
            (call $log (i32.const 0) (i32.const 4) (i32.const 0) (i32.const 4))
            (br_if $more (local.tee $count (i32.sub (local.get $count) (i32.const 1)))))
          (call $answer) (return (i32.const 0))))
      (if (i32.eq (local.get $letter) (i32.const 99)) ;; c
        (then
          (local.set $count (i32.const 100000000))
          (loop $more
            (br_if $more (local.tee $count (i32.sub (local.get $count) (i32.const 1)))))
          (call $answer) (return (i32.const 0))))
      (if (i32.eq (local.get $letter) (i32.const 106)) ;; j
        (then
          (local.set $count (i32.const 5000))
          (loop $more
            (drop (call $set.new))
            (br_if $more (local.tee $count (i32.sub (local.get $count) (i32.const 1)))))
          (call $answer) (return (i32.const 0))))
      (if (i32.eq (local.get $letter) (i32.const 121)) ;; y
        (then (call $answer) (return (i32.const 1)))) ;; give way
      (if (i32.eq (local.get $letter) (i32.const 102)) ;; f
        (then
          (call $answer)
          (return (i32.or (i32.shl (call $set.new) (i32.const 4)) (i32.const 2)))))

      (local.set $length (i32.const 2))
      (if (i32.eq (local.get $letter) (i32.const 122)) ;; z, and then as h
        (then (local.set $length (i32.const 100000)) (local.set $letter (i32.const 104))))
      (if (i32.ne (local.get $letter) (i32.const 104)) ;; not h
        (then (call $answer)))
      (local.set $result
        (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 12)))
      (local.set $status
        (call $ensure-local (i32.const 4) (local.get $length) (local.get $result)))
      (local.set $subtask (i32.shr_u (local.get $status) (i32.const 4)))
      ;; No number: the host answered at once.
      (if (i32.eqz (local.get $subtask))
        (then (return (call $answered (local.get $letter) (local.get $result)))))
      (i32.store (call $slot (local.get $subtask)) (local.get $letter))
      (i32.store offset=4 (call $slot (local.get $subtask)) (local.get $result))
      (local.set $set (call $set.new))
      (call $join (local.get $subtask) (local.get $set))
      (i32.or (i32.shl (local.get $set) (i32.const 4)) (i32.const 2))) ;; wait

    ;; After giving way, or for a call that has returned: it starts before it is
    ;; waited for, and nobody cancels it.
    (func (export "callback") (param $event i32) (param $subtask i32) (param i32) (result i32)
      (if (i32.eqz (local.get $event)) (then (return (i32.const 1))))
      (call $subtask.drop (local.get $subtask))
      (call $answered
        (i32.load (call $slot (local.get $subtask)))
        (i32.load offset=4 (call $slot (local.get $subtask)))))

    (func $answered (param $letter i32) (param $result i32) (result i32)
      (if (i32.eq (local.get $letter) (i32.const 98)) (then (unreachable))) ;; b
      (if (i32.eq (local.get $letter) (i32.const 104)) ;; h
        (then (call $task.return
          (i32.load8_u (local.get $result))
          (i32.load offset=4 (local.get $result))
          (i32.load offset=8 (local.get $result)))))
      (i32.const 0)))

  (core instance $main (instantiate $Main (with "host" (instance
    (export "memory" (memory $memory "memory"))
    (export "realloc" (func $memory "realloc"))
    (export "ensure-local" (func $ensure-local))
    (export "anything" (func $anything))
    (export "forget" (func $memory "forget"))
    (export "log" (func $log))
    (export "random-bytes" (func $random-bytes))
    (export "task.return" (func $task.return))
    (export "set.new" (func $set.new))
    (export "join" (func $join))
    (export "subtask.drop" (func $subtask.drop))))))

  (func (export "dispatch") async
    (param "kind" string) (param "call" string) (result (result string (error string)))
    (canon lift (core func $main "dispatch") async
      (memory (core memory $memory "memory")) (realloc (core func $memory "realloc"))
      (callback (core func $main "callback")))))
