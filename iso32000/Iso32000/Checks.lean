import Iso32000.Catalogue
import Iso32000.Generated
import Iso32000.Outline

/-!
The computable side of the gate: what each ledger row obliges the source tree
to show, which rows fall short, which clauses of the standard no row speaks
to, and which citations name clauses the standard does not have. `Gate.lean`
shows these lists empty; `Report.lean` prints them when they are not.

Chapter lists determine where rows belong. Check evidence against the whole
index: a second-edition reference may move to another chapter, and citations
outside chapters 7 to 14 still need to name real clauses.
-/

namespace Iso32000

/-- What a row's status obliges the source tree to show. -/
def Feature.obligationsMet (f : Feature) (citations : List Citation) : Bool :=
  match f.status with
  | .implemented => f.citedInCode citations && f.citedInTests citations
  | .incomplete => f.citedInCode citations && !f.note.trimAscii.isEmpty
  | .notImplemented | .outOfScope => !f.note.trimAscii.isEmpty

/-- The clauses of the standard every ledger must speak to: chapters 7 to 14
to depth 3, skipping the introductory `General` sub-clauses, plus the
normative annexes at depth 2. -/
def Outline.required : List Heading :=
  Outline.headings.filter fun h =>
    match h.ref with
    | .clause path =>
      match path with
      | chapter :: _ => 7 ≤ chapter && chapter ≤ 14 && path.length ≤ 3 && h.title != "General"
      | [] => false
    | .annex letter path =>
      ['A', 'B', 'C', 'D', 'E', 'F', 'I'].contains letter && path.length ≤ 1 && h.title != "General"

/-- A clause is spoken to when a row sits at or below it, or when a row above
it declares the whole area incomplete, not implemented or out of scope. An
`implemented` row above a clause does not vouch for that clause. -/
def Heading.spokenTo (h : Heading) (features : List Feature) : Bool :=
  features.any fun f =>
    h.ref.covers f.ref || (f.ref.covers h.ref && f.status != .implemented)

/-- One chapter list, or a group of chapters filed together. -/
structure Slice where
  keys : List Nat
  features : List Feature

def Gate.slices : List Slice := [
  ⟨[7], Catalogue.chapter7⟩,
  ⟨[8], Catalogue.chapter8⟩,
  ⟨[9], Catalogue.chapter9⟩,
  ⟨[10, 11], Catalogue.chapter10and11⟩,
  ⟨[12], Catalogue.chapter12⟩,
  ⟨[13], Catalogue.chapter13⟩,
  ⟨[14], Catalogue.chapter14⟩,
  ⟨[100], Catalogue.annexes⟩
]

def Gate.misfiledRows : List Feature :=
  Gate.slices.flatMap fun s => s.features.filter fun f => !s.keys.contains f.ref.chapterKey

def Gate.unslicedRows : List Feature :=
  let refs := (Gate.slices.flatMap (·.features)).map (·.ref)
  Catalogue.features.filter fun f => refs.count f.ref != 1

def Gate.offenders : List Feature :=
  Catalogue.features.filter fun f => !f.obligationsMet Generated.citations

def Gate.duplicateRefs : List Ref :=
  let refs := Catalogue.features.map (·.ref)
  refs.filter fun r => refs.count r > 1

def Gate.unaddressed : List Heading :=
  Outline.required.filter fun h => !h.spokenTo Catalogue.features

/-- Chapters and annexes have separate title lists. A numbered subclause may
also be an ancestor of an indexed heading. -/
def Outline.contains (r : Ref) : Bool :=
  match r with
  | .clause [] => false
  | .clause [n] => Outline.chapters.any (·.1 == n)
  | .annex l [] => Outline.annexes.any (·.1 == l)
  | _ => Outline.headings.any fun h => r.covers h.ref

def Gate.unknownRows : List Feature :=
  Catalogue.features.filter fun f => !Outline.contains f.ref

/-- The outline uses first-edition numbering. Unresolved mentions do not
name a clause and cannot count as evidence for a row. -/
def Citation.dangling (c : Citation) : Bool :=
  c.part != some 2 && c.ref.any fun r => !Outline.contains r

def Gate.danglingCitations : List Citation := Generated.citations.filter Citation.dangling

end Iso32000
