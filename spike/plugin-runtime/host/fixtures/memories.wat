;; Four memories of 20 MiB, each far below a 64 MiB limit and together above
;; it. `StoreLimits` would let them all in.
(component
  (core module $m
    (memory (export "m") 1)
    (func (export "grow")
      (drop (memory.grow (i32.const 319)))))
  (core instance $a (instantiate $m))
  (core instance $b (instantiate $m))
  (core instance $c (instantiate $m))
  (core instance $d (instantiate $m))
  (func (export "grow-a") (canon lift (core func $a "grow")))
  (func (export "grow-b") (canon lift (core func $b "grow")))
  (func (export "grow-c") (canon lift (core func $c "grow")))
  (func (export "grow-d") (canon lift (core func $d "grow")))
)
