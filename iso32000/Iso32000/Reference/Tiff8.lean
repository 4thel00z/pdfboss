import Iso32000.Reference.Bytes

/-!
TIFF predictor 2 with 8-bit components (ISO 32000-1 §7.4.4.4).
The queue holds one pixel in component order. Each byte replaces the
component it was predicted from. A new row starts with a zero pixel, so its first pixel is stored literally.
-/

namespace Iso32000.Reference.Tiff8

def leftPixel (colors columns index : Nat) (queue : List Nat) : List Nat :=
  if index % (colors * columns) == 0 then List.replicate colors 0 else queue

def difference (byte left : Nat) : Nat := (byte + 256 - left % 256) % 256

def restore (delta left : Nat) : Nat := (delta + left) % 256

def encodeFrom (colors columns : Nat) : List Nat → Nat → List Nat → List Nat
  | [], _, _ => []
  | b :: bs, i, queue =>
    let pixel := leftPixel colors columns i queue
    difference b (pixel.headD 0) :: encodeFrom colors columns bs (i + 1) (pixel.tail ++ [b])

def decodeFrom (colors columns : Nat) : List Nat → Nat → List Nat → List Nat
  | [], _, _ => []
  | d :: ds, i, queue =>
    let pixel := leftPixel colors columns i queue
    let b := restore d (pixel.headD 0)
    b :: decodeFrom colors columns ds (i + 1) (pixel.tail ++ [b])

def encode (colors columns : Nat) (bs : List Nat) : List Nat :=
  encodeFrom colors columns bs 0 []

def decode (colors columns : Nat) (ds : List Nat) : List Nat :=
  decodeFrom colors columns ds 0 []

theorem restore_difference (byte left : Nat) (h : byte < 256) :
    restore (difference byte left) left = byte := by
  unfold restore difference
  omega

/-- This also covers a partial final row and differences that wrap modulo 256. -/
theorem decode_encode (colors columns : Nat) (bs : List Nat) (h : AllBytes bs) :
    decode colors columns (encode colors columns bs) = bs := by
  suffices ∀ i queue, decodeFrom colors columns (encodeFrom colors columns bs i queue)
      i queue = bs from this 0 []
  induction bs with
  | nil => intros; rfl
  | cons b rest ih =>
    intro i queue
    simp only [encodeFrom, decodeFrom, restore_difference b _ h.head, ih h.tail]

-- Two RGB rows. The last pixel of the first row cannot affect the second.
#guard decode 3 2 [255, 1, 2, 2, 255, 1, 9, 8, 7] == [255, 1, 2, 1, 0, 3, 9, 8, 7]

end Iso32000.Reference.Tiff8
