import Iso32000.Reference.Bytes

/-!
The RunLengthDecode filter of ISO 32000-1 §7.4.5, as an executable reference:
a length byte `0` to `127` is followed by that many plus one literal bytes, a
length byte `129` to `255` is followed by one byte to repeat `257 - length`
times, and `128` is the end of data.

`decode_runs` proves that decoding any mixture of legal runs ignores all
bytes after EOD and returns the specified output. `decode_encode` specializes
this result to the literal encoder.
-/

namespace Iso32000.Reference.RunLength

/-- The end-of-data length byte. -/
def eod : Nat := 128

/-- Literal runs of at most 128 bytes, then the end-of-data byte. -/
def encode (bs : List Nat) : List Nat :=
  match bs with
  | [] => [eod]
  | b :: rest =>
    let chunk := (b :: rest).take 128
    (chunk.length - 1) :: (chunk ++ encode ((b :: rest).drop 128))
termination_by bs.length
decreasing_by simp; omega

/-- Reads runs until the end-of-data byte; data that simply ends is accepted. -/
def decode (cs : List Nat) : Except String (List Nat) :=
  match cs with
  | [] => .ok []
  | l :: rest =>
    if l == eod then .ok []
    else if l < 128 then
      if rest.length < l + 1 then .error "truncated literal run"
      else (decode (rest.drop (l + 1))).map (fun tail => rest.take (l + 1) ++ tail)
    else
      match rest with
      | [] => .error "truncated repeat run"
      | b :: rest' => (decode rest').map (fun tail => List.replicate (257 - l) b ++ tail)
termination_by cs.length
decreasing_by all_goals simp; omega

theorem encode_cons (b : Nat) (rest : List Nat) :
    encode (b :: rest) =
      (((b :: rest).take 128).length - 1) ::
        (((b :: rest).take 128) ++ encode ((b :: rest).drop 128)) := by
  rw [encode]

theorem decode_cons (l : Nat) (rest : List Nat) :
    decode (l :: rest) =
      if l == eod then .ok []
      else if l < 128 then
        if rest.length < l + 1 then .error "truncated literal run"
        else (decode (rest.drop (l + 1))).map (fun tail => rest.take (l + 1) ++ tail)
      else
        match rest with
        | [] => .error "truncated repeat run"
        | b :: rest' => (decode rest').map (fun tail => List.replicate (257 - l) b ++ tail) := by
  rw [decode.eq_def]

/-- `Runs input output` describes complete literal and repeat runs ending at
an EOD marker. Bytes after the marker do not contribute to the output. -/
inductive Runs : List Nat → List Nat → Prop where
  | stop (trailing : List Nat) : Runs (eod :: trailing) []
  | literal {l : Nat} {chunk rest out : List Nat} (hl : l < 128)
      (hlen : chunk.length = l + 1) (next : Runs rest out) :
      Runs (l :: (chunk ++ rest)) (chunk ++ out)
  | replicate {l b : Nat} {rest out : List Nat} (hlo : 128 < l) (hhi : l < 256)
      (next : Runs rest out) : Runs (l :: b :: rest) (List.replicate (257 - l) b ++ out)

/-- Decoding any mixture of legal runs yields exactly their concatenated output. -/
theorem decode_runs {input output : List Nat} (h : Runs input output) :
    decode input = .ok output := by
  induction h with
  | stop trailing => simp [decode_cons]
  | @literal l chunk rest out hl hlen _ ih =>
    have hne : l ≠ eod := by unfold eod; omega
    rw [decode_cons]
    simp [hne, hl, ← hlen, ih, Except.map]
  | @replicate l b rest out hlo _ _ ih =>
    have hne : l ≠ eod := by unfold eod; omega
    have hlarge : ¬ l < 128 := by omega
    simp [decode_cons, hne, hlarge, ih, Except.map]

theorem runs_encode (bs trailing : List Nat) : Runs (encode bs ++ trailing) bs := by
  induction bs using encode.induct with
  | case1 => rw [encode]; exact .stop trailing
  | case2 b rest ih =>
    have hlen : ((b :: rest).take 128).length = min 128 (rest.length + 1) := by
      simp [List.length_take]; omega
    rw [encode_cons, List.cons_append, List.append_assoc]
    conv => rhs; rw [← List.take_append_drop 128 (b :: rest)]
    exact .literal (by omega) (by omega) ih

theorem decode_encode (bs : List Nat) : decode (encode bs) = .ok bs := by
  simpa using decode_runs (runs_encode bs [])

end Iso32000.Reference.RunLength
