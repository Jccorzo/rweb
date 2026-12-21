;; A guest written without the SDK: shows "off", and "on" after a click, toggling.
(module
  (import "rweb" "output" (func $output (param i32 i32)))
  (memory (export "memory") 1)

  ;; Output records, written out by hand (docs/VIEW.md, docs/GUEST.md):
  ;;   0: snapshot (tag 2, 24 bytes): create 1 box, root 1, create 2 text, text 2 "off",
  ;;      insert 1 0 2
  ;;  32: the same snapshot saying "on" (23 bytes)
  ;;  64: patch (tag 4): text 2 "off"
  ;;  80: patch (tag 4): text 2 "on"
  (data (i32.const 0) "\02\18\02\03\01\01\00\0e\01\01\02\03\02\02\00\08\04\02off\0a\03\01\00\02")
  (data (i32.const 32) "\02\17\02\03\01\01\00\0e\01\01\02\03\02\02\00\08\03\02on\0a\03\01\00\02")
  (data (i32.const 64) "\04\06\08\04\02off")
  (data (i32.const 80) "\04\05\08\03\02on")

  (global $on (mut i32) (i32.const 0))

  ;; Every call's input goes at 1024.
  (func (export "rweb_alloc") (param $len i32) (result i32)
    (if (result i32) (i32.le_u (local.get $len) (i32.const 60000))
      (then (i32.const 1024))
      (else (i32.const 0))))

  (func $snapshot
    (if (global.get $on)
      (then (call $output (i32.const 32) (i32.const 25)))
      (else (call $output (i32.const 0) (i32.const 26)))))

  (func (export "rweb_start") (param $ptr i32) (param $len i32) (result i32)
    (call $snapshot)
    (i32.const 0))

  ;; Walks the input records; each click in an `events` record (tag 4) toggles, and a
  ;; `resync` (tag 8) asks for a snapshot. Tags and lengths are read as single bytes: this
  ;; guest gives up (returns 1) on a record of 128 bytes or more.
  (func (export "rweb_input") (param $ptr i32) (param $len i32) (result i32)
    (local $end i32) (local $p i32) (local $tag i32) (local $size i32)
    (local $q i32) (local $clicked i32) (local $resync i32)
    (local.set $end (i32.add (local.get $ptr) (local.get $len)))
    (local.set $p (local.get $ptr))
    (block $done
      (loop $records
        (br_if $done (i32.ge_u (local.get $p) (local.get $end)))
        (local.set $tag (i32.load8_u (local.get $p)))
        (local.set $size (i32.load8_u offset=1 (local.get $p)))
        (if (i32.ge_u (i32.or (local.get $tag) (local.get $size)) (i32.const 128))
          (then (return (i32.const 1))))
        (local.set $p (i32.add (local.get $p) (i32.const 2)))
        (if (i32.eq (local.get $tag) (i32.const 8))
          (then (local.set $resync (i32.const 1))))
        (if (i32.eq (local.get $tag) (i32.const 4))
          (then
            (local.set $q (local.get $p))
            (block $events_done
              (loop $events
                (br_if $events_done
                  (i32.ge_u (local.get $q) (i32.add (local.get $p) (local.get $size))))
                (if (i32.eq (i32.load8_u (local.get $q)) (i32.const 1))
                  (then
                    (global.set $on (i32.xor (global.get $on) (i32.const 1)))
                    (local.set $clicked (i32.const 1))))
                (local.set $q
                  (i32.add (local.get $q)
                    (i32.add (i32.const 2) (i32.load8_u offset=1 (local.get $q)))))
                (br $events)))))
        (local.set $p (i32.add (local.get $p) (local.get $size)))
        (br $records)))
    (if (local.get $resync)
      (then (call $snapshot))
      (else
        (if (local.get $clicked)
          (then
            (if (global.get $on)
              (then (call $output (i32.const 80) (i32.const 7)))
              (else (call $output (i32.const 64) (i32.const 8))))))))
    (i32.const 0))
)
