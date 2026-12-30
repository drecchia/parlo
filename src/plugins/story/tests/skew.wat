;; A plugin written for a newer Parlo: it imports a function and a draft
;; package this one lacks, asks `host.has` for them, and does without. Once it
;; is enabled its menu has "From afar"; were anything new said to be there, it
;; would trap.
;;
;; It was built with a later patch of the API. The lines marked ";; newer" are
;; taken out for the older plugin, which knows nothing but `ui.set`, of 0.1.0.
(component
  (import "parlo:plugin/host@0.1.9" (instance $host ;; newer
    (export "has" (func (param "name" string) (result bool))) ;; newer
    (export "sparkle" (func)))) ;; newer
  (import "parlo:draft-sky/dome@0.0.3" (instance (export "glow" (func)))) ;; newer
  (import "parlo:plugin/ui@0.1.9" (instance $ui
    (export "set" (func async
      (param "request" string) (result (result string (error string)))))))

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

  (core func $has (canon lower (func $host "has") (memory (core memory $memory "memory")))) ;; newer
  (core func $sparkle (canon lower (func $host "sparkle"))) ;; newer
  (core func $set (canon lower (func $ui "set")
    async (memory (core memory $memory "memory")) (realloc (core func $memory "realloc"))))
  (core func $task.return (canon task.return
    (result (result string (error string))) (memory (core memory $memory "memory"))))
  (core func $set.new (canon waitable-set.new))
  (core func $join (canon waitable.join))
  (core func $subtask.drop (canon subtask.drop))

  (core module $Main
    (import "host" "memory" (memory 1))
    (import "host" "realloc" (func $realloc (param i32 i32 i32 i32) (result i32)))
    (import "host" "has" (func $has (param i32 i32) (result i32))) ;; newer
    (import "host" "sparkle" (func $sparkle)) ;; newer
    (import "host" "set" (func $set (param i32 i32 i32) (result i32)))
    (import "host" "task.return" (func $task.return (param i32 i32 i32)))
    (import "host" "set.new" (func $set.new (result i32)))
    (import "host" "join" (func $join (param i32 i32)))
    (import "host" "subtask.drop" (func $subtask.drop (param i32)))
    (data (i32.const 0) "{\"anchor\":\"message-menu\",\"key\":\"*\",\"tree\":{\"items\":[{\"label\":\"From afar\",\"action\":\"a\"}]},\"keep\":\"stored\"}host.sparkleanchor:sky-bandevent:sky.fell")
    (global $result (mut i32) (i32.const 0))

    (func (export "dispatch") (param i32 i32 i32 i32) (result i32)
      (local $status i32) (local $waiting i32)
      (if (call $has (i32.const 105) (i32.const 12)) (then (call $sparkle))) ;; newer
      (if (call $has (i32.const 117) (i32.const 15)) (then (unreachable))) ;; newer
      (if (call $has (i32.const 132) (i32.const 14)) (then (unreachable))) ;; newer
      (global.set $result
        (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 12)))
      (local.set $status
        (call $set (i32.const 0) (i32.const 105) (global.get $result)))
      ;; No number: the host answered at once.
      (if (i32.eqz (i32.shr_u (local.get $status) (i32.const 4)))
        (then (return (call $answered))))
      (local.set $waiting (call $set.new))
      (call $join (i32.shr_u (local.get $status) (i32.const 4)) (local.get $waiting))
      (i32.or (i32.shl (local.get $waiting) (i32.const 4)) (i32.const 2)))

    (func (export "callback") (param i32) (param $subtask i32) (param i32) (result i32)
      (call $subtask.drop (local.get $subtask))
      (call $answered))

    ;; What the host said is the handler's answer.
    (func $answered (result i32)
      (call $task.return
        (i32.load8_u (global.get $result))
        (i32.load offset=4 (global.get $result))
        (i32.load offset=8 (global.get $result)))
      (i32.const 0)))

  (core instance $main (instantiate $Main (with "host" (instance
    (export "memory" (memory $memory "memory"))
    (export "realloc" (func $memory "realloc"))
    (export "has" (func $has)) ;; newer
    (export "sparkle" (func $sparkle)) ;; newer
    (export "set" (func $set))
    (export "task.return" (func $task.return))
    (export "set.new" (func $set.new))
    (export "join" (func $join))
    (export "subtask.drop" (func $subtask.drop))))))

  (func (export "dispatch") async
    (param "kind" string) (param "call" string) (result (result string (error string)))
    (canon lift (core func $main "dispatch") async
      (memory (core memory $memory "memory")) (realloc (core func $memory "realloc"))
      (callback (core func $main "callback")))))
