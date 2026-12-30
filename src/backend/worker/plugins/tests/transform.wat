;; A transform that does what the letter after "#" in its text says: `t` traps, `w`
;; never answers, and what it does not know passes.
(component
  (core module $Memory
    (memory (export "memory") 32)
    (global $free (mut i32) (i32.const 65536))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $at i32)
      (local.set $at (global.get $free))
      (global.set $free (i32.and
        (i32.add (i32.add (local.get $at) (local.get 3)) (i32.const 7))
        (i32.const -8)))
      (local.get $at)))
  (core instance $memory (instantiate $Memory))
  (core func $task.return (canon task.return
    (result (result string (error string))) (memory (core memory $memory "memory"))))
  (core func $set.new (canon waitable-set.new))

  (core module $Main
    (import "host" "memory" (memory 1))
    (import "host" "task.return" (func $task.return (param i32 i32 i32)))
    (import "host" "set.new" (func $set.new (result i32)))
    (data (i32.const 0) "{\"verdict\":\"continue\"}{\"verdict\":\"continue\",\"text\":\"changed #p\"}{\"verdict\":\"park\",\"reason\":\"Look at it first\"}{\"verdict\":\"stop\",\"reason\":\"One is waiting\"}")

    (func (export "dispatch") (param i32 i32) (param $call i32) (param $size i32) (result i32)
      (local $end i32) (local $letter i32)
      (local.set $end (i32.add (local.get $call) (local.get $size)))
      (block $found (loop $next
        (br_if $found (i32.ge_u (local.get $call) (local.get $end)))
        (if (i32.eq (i32.load8_u (local.get $call)) (i32.const 35)) ;; #
          (then
            (local.set $letter (i32.load8_u offset=1 (local.get $call)))
            (br $found)))
        (local.set $call (i32.add (local.get $call) (i32.const 1)))
        (br $next)))
      (if (i32.eq (local.get $letter) (i32.const 116)) (then (unreachable))) ;; t
      (if (i32.eq (local.get $letter) (i32.const 119)) ;; w
        (then (return (i32.or (i32.shl (call $set.new) (i32.const 4)) (i32.const 2)))))
      (if (i32.eq (local.get $letter) (i32.const 99)) ;; c
        (then (return (call $say (i32.const 22) (i32.const 42)))))
      (if (i32.eq (local.get $letter) (i32.const 107)) ;; k
        (then (return (call $say (i32.const 64) (i32.const 46)))))
      (if (i32.eq (local.get $letter) (i32.const 98)) ;; b
        (then (return (call $say (i32.const 110) (i32.const 44)))))
      (call $say (i32.const 0) (i32.const 22)))

    (func (export "callback") (param i32 i32 i32) (result i32) (unreachable))

    (func $say (param $at i32) (param $size i32) (result i32)
      (call $task.return (i32.const 0) (local.get $at) (local.get $size))
      (i32.const 0)))

  (core instance $main (instantiate $Main (with "host" (instance
    (export "memory" (memory $memory "memory"))
    (export "task.return" (func $task.return))
    (export "set.new" (func $set.new))))))

  (func (export "dispatch") async
    (param "kind" string) (param "call" string) (result (result string (error string)))
    (canon lift (core func $main "dispatch") async
      (memory (core memory $memory "memory")) (realloc (core func $memory "realloc"))
      (callback (core func $main "callback")))))
