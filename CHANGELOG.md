# Changelog

## [2.18.2](https://github.com/4thel00z/pdfboss/compare/v2.18.1...v2.18.2) (2026-12-25)


### Bug Fixes

* **render:** satisfy the Rust 1.101 clippy lint in the calculator ([#294](https://github.com/4thel00z/pdfboss/issues/294)) ([d677c98](https://github.com/4thel00z/pdfboss/commit/d677c98609245d49bf1d5f7636c294fe20308dfb))

## [2.18.1](https://github.com/4thel00z/pdfboss/compare/v2.18.0...v2.18.1) (2026-12-25)


### Bug Fixes

* **write:** copy references to missing objects as null ([#292](https://github.com/4thel00z/pdfboss/issues/292)) ([fa001a1](https://github.com/4thel00z/pdfboss/commit/fa001a19816cd160e4f859c596e5f30768f1c9d3))

## [2.18.0](https://github.com/4thel00z/pdfboss/compare/v2.17.0...v2.18.0) (2026-12-23)


### Features

* read collections, form metadata, CID font descriptors and document attributes (ISO 32000) ([#289](https://github.com/4thel00z/pdfboss/issues/289)) ([f9ff667](https://github.com/4thel00z/pdfboss/commit/f9ff6672859dd5824a9b51d5d2c7069874173fad))


### Documentation

* **failure-modes:** name the bullet evidence by the squash commit ([#290](https://github.com/4thel00z/pdfboss/issues/290)) ([1b8a591](https://github.com/4thel00z/pdfboss/commit/1b8a59158d05c6c04e8132d6a22d52cece53f8f9))

## [2.17.0](https://github.com/4thel00z/pdfboss/compare/v2.16.3...v2.17.0) (2026-11-28)


### Features

* **write:** measure Symbol and ZapfDingbats text with their AFM widths ([#286](https://github.com/4thel00z/pdfboss/issues/286)) ([2a4a58d](https://github.com/4thel00z/pdfboss/commit/2a4a58dcca7f51547b23a4754dd55b661a6c2af2))


### Bug Fixes

* **write:** convert /Prev and /XRefStm offsets with try_from ([#287](https://github.com/4thel00z/pdfboss/issues/287)) ([cecd266](https://github.com/4thel00z/pdfboss/commit/cecd26654ff62771c5bee1924dab7f0901c1fee2))


### Documentation

* **failure-modes:** name the 2.16.3 evidence by the squash commits ([#284](https://github.com/4thel00z/pdfboss/issues/284)) ([e0f701c](https://github.com/4thel00z/pdfboss/commit/e0f701c42d0d5d48273d96eb408680747e343daf))

## [2.16.3](https://github.com/4thel00z/pdfboss/compare/v2.16.2...v2.16.3) (2026-11-27)


### Bug Fixes

* **core:** count pages from the walked tree, tolerate a bad /Prev, skip commented endstream ([#277](https://github.com/4thel00z/pdfboss/issues/277)) ([44341cb](https://github.com/4thel00z/pdfboss/commit/44341cb70e5651ebfd9c9d49b8d46f161669b39c))
* **core:** end inline images without /L at a real EI ([#279](https://github.com/4thel00z/pdfboss/issues/279)) ([8ed4723](https://github.com/4thel00z/pdfboss/commit/8ed4723437020ff2a85229e37ec3ca6c930ff0d7))
* **markdown:** continue a table row taller than a page onto following pages ([#282](https://github.com/4thel00z/pdfboss/issues/282)) ([dc1953e](https://github.com/4thel00z/pdfboss/commit/dc1953ed46920fb70ae062759be4bf680977c89c))
* **render:** advance embedded Type 1 and CFF glyphs by the font program width ([#280](https://github.com/4thel00z/pdfboss/issues/280)) ([e6bd953](https://github.com/4thel00z/pdfboss/commit/e6bd9534a33c16d5a6e533f7e81c7c507474e820))
* resolve indirect crypt filters, carry /XRefStm into hybrid appends ([#278](https://github.com/4thel00z/pdfboss/issues/278)) ([bbddf61](https://github.com/4thel00z/pdfboss/commit/bbddf61e76a9d39360f1a3501e6f5a741ec7b8ef))
* Symbol and ZapfDingbats glyph names in text_width, check 206 Content-Range ([#281](https://github.com/4thel00z/pdfboss/issues/281)) ([2dbd19a](https://github.com/4thel00z/pdfboss/commit/2dbd19a96b7dab27c3103d72a9d47be862c54c23))

## [2.16.2](https://github.com/4thel00z/pdfboss/compare/v2.16.1...v2.16.2) (2026-11-13)


### Performance Improvements

* **py:** release the GIL while Document reads wait for the document lock ([#274](https://github.com/4thel00z/pdfboss/issues/274)) ([f9e11a9](https://github.com/4thel00z/pdfboss/commit/f9e11a93369582d4ac10245be5f4ca1e224ba5ea))

## [2.16.1](https://github.com/4thel00z/pdfboss/compare/v2.16.0...v2.16.1) (2026-10-28)


### Performance Improvements

* **py:** look pages up off the seed, never off the shared document lock ([#270](https://github.com/4thel00z/pdfboss/issues/270)) ([1fc6990](https://github.com/4thel00z/pdfboss/commit/1fc699031fb6f773f9886eee33cbd4abcd7654b5))

## [2.16.0](https://github.com/4thel00z/pdfboss/compare/v2.15.1...v2.16.0) (2026-10-26)


### ⚠ BREAKING CHANGES

* **all:** remove every panic site from production code ([#256](https://github.com/4thel00z/pdfboss/issues/256))

### Miscellaneous Chores

* release 2.16.0 ([31fac30](https://github.com/4thel00z/pdfboss/commit/31fac3097cdf4f3f266ed75e338baa744c96a4f7))


### Code Refactoring

* **all:** remove every panic site from production code ([#256](https://github.com/4thel00z/pdfboss/issues/256)) ([656ffd1](https://github.com/4thel00z/pdfboss/commit/656ffd1ccca33e80710ec75105cbd5b742345535))

## [2.15.1](https://github.com/4thel00z/pdfboss/compare/v2.15.0...v2.15.1) (2026-10-12)


### Performance Improvements

* **write:** pass plain PNGs through without decoding ([#262](https://github.com/4thel00z/pdfboss/issues/262)) ([7d34eee](https://github.com/4thel00z/pdfboss/commit/7d34eeec210e1a01f0a41019460d7a677ce4b776))

## [2.15.0](https://github.com/4thel00z/pdfboss/compare/v2.14.1...v2.15.0) (2026-10-12)


### Features

* **write:** arbitrary page sizes and the full ISO 216 series ([#260](https://github.com/4thel00z/pdfboss/issues/260)) ([ef0951b](https://github.com/4thel00z/pdfboss/commit/ef0951b51908789cc2be7ae0b37dfca445a6b31c))

## [2.14.1](https://github.com/4thel00z/pdfboss/compare/v2.14.0...v2.14.1) (2026-10-11)


### Bug Fixes

* **text:** read a line drawn twice in place once ([#258](https://github.com/4thel00z/pdfboss/issues/258)) ([06aeff6](https://github.com/4thel00z/pdfboss/commit/06aeff6e9df97e4ecc6737fc6fa650c0efccb028))


### Documentation

* **async:** state the batching and cancellation behaviour of elements() and spans() ([#257](https://github.com/4thel00z/pdfboss/issues/257)) ([0e96e90](https://github.com/4thel00z/pdfboss/commit/0e96e905f893f9c5e42db21ca4e077d3d42eefab))

## [2.14.0](https://github.com/4thel00z/pdfboss/compare/v2.13.2...v2.14.0) (2026-10-11)


### Features

* **layout:** expose layout blocks to Python with tunable thresholds ([#252](https://github.com/4thel00z/pdfboss/issues/252)) ([b3386ea](https://github.com/4thel00z/pdfboss/commit/b3386ea48223fd22d79224e0beef95c6d0ef152c))


### Performance Improvements

* **py:** batch async element and span iteration across the Rust boundary ([#255](https://github.com/4thel00z/pdfboss/issues/255)) ([eab6f6a](https://github.com/4thel00z/pdfboss/commit/eab6f6a66715a026a7fd0e6c0e4a86a754f58901))

## [2.13.2](https://github.com/4thel00z/pdfboss/compare/v2.13.1...v2.13.2) (2026-10-11)


### Bug Fixes

* **render:** paint CFF OpenType in FontFile2 and default CID widths to 1000 ([#249](https://github.com/4thel00z/pdfboss/issues/249)) ([f47cb0a](https://github.com/4thel00z/pdfboss/commit/f47cb0ab00dc7318ce1a0eb554f5475bc0d99b0c))
* **text:** lay out text turned a quarter in its own upright frame ([#251](https://github.com/4thel00z/pdfboss/issues/251)) ([8bc3120](https://github.com/4thel00z/pdfboss/commit/8bc3120136359a41b01c580dc5574eb6a9a8b4b9))

## [2.13.1](https://github.com/4thel00z/pdfboss/compare/v2.13.0...v2.13.1) (2026-10-03)


### Bug Fixes

* **output:** open no word gap at a mark drawn as its own glyph ([#245](https://github.com/4thel00z/pdfboss/issues/245)) ([ed30ed4](https://github.com/4thel00z/pdfboss/commit/ed30ed42be7080e1c7ac0b4263b65d83b89ca8f2))
* **output:** put a mark on the glyph drawn under it ([#248](https://github.com/4thel00z/pdfboss/issues/248)) ([3fc322f](https://github.com/4thel00z/pdfboss/commit/3fc322f974f742de8a37370536d5cbf8996976dd))

## [2.13.0](https://github.com/4thel00z/pdfboss/compare/v2.12.0...v2.13.0) (2026-10-02)


### Features

* **output:** put right-to-left lines in reading order ([#243](https://github.com/4thel00z/pdfboss/issues/243)) ([ebb5336](https://github.com/4thel00z/pdfboss/commit/ebb53361c8ee06bcb1d12a8eec7e4b18adb807da))

## [2.12.0](https://github.com/4thel00z/pdfboss/compare/v2.11.0...v2.12.0) (2026-10-01)


### Features

* optional content usage, intent and the groups reader (ISO 32000 batch 14) ([#235](https://github.com/4thel00z/pdfboss/issues/235)) ([81f5275](https://github.com/4thel00z/pdfboss/commit/81f52758fed6c04d5925033c0a79bae0a6b8d247))
* split into parts one at a time, from bytes or an upload stream ([#242](https://github.com/4thel00z/pdfboss/issues/242)) ([3853b24](https://github.com/4thel00z/pdfboss/commit/3853b243e0d2c3081b7c44f5a3a34138f9abcd7e))
* structure content items, OBJR annotations in the reading order (ISO 32000 batch 15) ([#238](https://github.com/4thel00z/pdfboss/issues/238)) ([69007ae](https://github.com/4thel00z/pdfboss/commit/69007aeb5ab06ed05eb919a545b2cc7722021c1b))
* **text:** read the descriptor's font family, stretch and weight onto spans (ISO 32000 14.8.2.4.3) ([#240](https://github.com/4thel00z/pdfboss/issues/240)) ([629006e](https://github.com/4thel00z/pdfboss/commit/629006e04b5f6ea9363d036656b8e5682f042675))


### Performance Improvements

* **core:** load the structure tree once per document walk and fork it per worker ([#241](https://github.com/4thel00z/pdfboss/issues/241)) ([3eef92b](https://github.com/4thel00z/pdfboss/commit/3eef92b24b3204706afb546a0a9dc7894e3aa78e))


### Documentation

* **failure-modes:** name the optional content usage evidence after its squash hash 81f5275 ([#235](https://github.com/4thel00z/pdfboss/issues/235)) ([#237](https://github.com/4thel00z/pdfboss/issues/237)) ([ec3d0c7](https://github.com/4thel00z/pdfboss/commit/ec3d0c740920376d21a5b44eb718ca3b41d040c0))

## [2.11.0](https://github.com/4thel00z/pdfboss/compare/v2.10.0...v2.11.0) (2026-09-21)


### Features

* **aio:** send caller headers on every request of open_url ([#231](https://github.com/4thel00z/pdfboss/issues/231)) ([488a96f](https://github.com/4thel00z/pdfboss/commit/488a96f095146bc4f8e177318de192f36cd5c455))


### Bug Fixes

* **core:** report an unavailable OS random source instead of panicking ([#227](https://github.com/4thel00z/pdfboss/issues/227)) ([c7ca7f5](https://github.com/4thel00z/pdfboss/commit/c7ca7f5fc59a90f87ad3c6fb92246c3de7451d60))
* **render:** key the glyph span cache by the glyph, and stop short-circuiting the coverage scans ([#225](https://github.com/4thel00z/pdfboss/issues/225)) ([ce44397](https://github.com/4thel00z/pdfboss/commit/ce4439703a2105532adbc120c5f18992c4921ace))


### Documentation

* **bench:** refresh olmOCR and diversity numbers at 2.10.0 ([#222](https://github.com/4thel00z/pdfboss/issues/222)) ([c6bb34a](https://github.com/4thel00z/pdfboss/commit/c6bb34a1c2650d6edb90bc5e01efdc4dedc225b6))
* **failure-modes:** name the glyph span key evidence after its squash hash ce44397 ([#229](https://github.com/4thel00z/pdfboss/issues/229)) ([18f08d3](https://github.com/4thel00z/pdfboss/commit/18f08d319df39ff17a38a253e4a6e67bdcc6df8f))
* **failure-modes:** name the shallow-edges evidence after its squash hash fbdc6d1 ([#224](https://github.com/4thel00z/pdfboss/issues/224)) ([ce00af5](https://github.com/4thel00z/pdfboss/commit/ce00af57956e5cc271c40584ace78bb7f9b63606))
* **failure-modes:** rows for the two transparency group fixes ([#228](https://github.com/4thel00z/pdfboss/issues/228)) ([63ca374](https://github.com/4thel00z/pdfboss/commit/63ca37491e62eb79ff86efc91b13efb29fead5bc))
* **iso32000:** say to re-index after every merge from main ([#221](https://github.com/4thel00z/pdfboss/issues/221)) ([40da75f](https://github.com/4thel00z/pdfboss/commit/40da75f0a3eaa9eecc67a8c79085d44f4ce1ca49))

## [2.10.0](https://github.com/4thel00z/pdfboss/compare/v2.9.1...v2.10.0) (2026-09-19)


### Features

* read annotations and actions as data (ISO 32000 batch 13) ([#216](https://github.com/4thel00z/pdfboss/issues/216)) ([a684471](https://github.com/4thel00z/pdfboss/commit/a684471fa92cd43ce3d8433f201330b9feadafb1))


### Performance Improvements

* **render:** take coverage from each edge's area, not four sampled heights ([#218](https://github.com/4thel00z/pdfboss/issues/218)) ([fbdc6d1](https://github.com/4thel00z/pdfboss/commit/fbdc6d135cfba95c77ddc64810a29c09dd731ea9))


### Documentation

* **iso32000:** correct the transparency group rows after the group compositing fix ([#215](https://github.com/4thel00z/pdfboss/issues/215)) ([100c855](https://github.com/4thel00z/pdfboss/commit/100c8553f1e4748bb71e7d138198f43544d587ad))

## [2.9.1](https://github.com/4thel00z/pdfboss/compare/v2.9.0...v2.9.1) (2026-09-18)


### Performance Improvements

* **render:** order scanline crossings with an insertion pass ([#213](https://github.com/4thel00z/pdfboss/issues/213)) ([25f47d0](https://github.com/4thel00z/pdfboss/commit/25f47d015027303b81ad8fac74677cba69ff0253))

## [2.9.0](https://github.com/4thel00z/pdfboss/compare/v2.8.0...v2.9.0) (2026-09-17)


### Features

* **py:** requirement, legal, viewport and separation readers in the Python bindings ([#200](https://github.com/4thel00z/pdfboss/issues/200)) ([117ed40](https://github.com/4thel00z/pdfboss/commit/117ed40f95ea8487731940c7c7d15edb431d4553))


### Documentation

* **failure-modes:** name the group blend evidence after its squash hash ec99251 ([#199](https://github.com/4thel00z/pdfboss/issues/199)) ([e5a9f7a](https://github.com/4thel00z/pdfboss/commit/e5a9f7a92a6368a00942b5af092fbecc7922a265))

## [2.8.0](https://github.com/4thel00z/pdfboss/compare/v2.7.0...v2.8.0) (2026-09-17)


### Features

* read catalog-level structures (ISO 32000 batch 12) ([#184](https://github.com/4thel00z/pdfboss/issues/184)) ([97e409a](https://github.com/4thel00z/pdfboss/commit/97e409aff8cc5dabae8342e3be492f70c54c85a6))

## [2.7.0](https://github.com/4thel00z/pdfboss/compare/v2.6.1...v2.7.0) (2026-09-15)


### Features

* **text:** place every drawn image without decoding it ([#196](https://github.com/4thel00z/pdfboss/issues/196)) ([dd42270](https://github.com/4thel00z/pdfboss/commit/dd422704ff80fbe452766e659acafb8dd232bbcf))

## [2.6.1](https://github.com/4thel00z/pdfboss/compare/v2.6.0...v2.6.1) (2026-09-14)


### Bug Fixes

* **render:** non-isolated groups render over their backdrop; annotation appearances are groups ([#194](https://github.com/4thel00z/pdfboss/issues/194)) ([ec99251](https://github.com/4thel00z/pdfboss/commit/ec9925119fb20eb610cde6588a2b03316a8c310f))

## [2.6.0](https://github.com/4thel00z/pdfboss/compare/v2.5.0...v2.6.0) (2026-09-14)


### Features

* **output:** table structure from lane bands, drawn lattices and open rules ([#188](https://github.com/4thel00z/pdfboss/issues/188)) ([552a8b6](https://github.com/4thel00z/pdfboss/commit/552a8b668f0b2878ac5afd591126061f96dfac79))


### Documentation

* forms, bookmarks and attachments chapter; annotations and transparency groups in the guide ([#193](https://github.com/4thel00z/pdfboss/issues/193)) ([dd7218f](https://github.com/4thel00z/pdfboss/commit/dd7218ffe16ff8e67f5220d987243da9e6cf3acf))

## [2.5.0](https://github.com/4thel00z/pdfboss/compare/v2.4.0...v2.5.0) (2026-09-13)


### Features

* **py:** document and page structure readers in the Python bindings ([#189](https://github.com/4thel00z/pdfboss/issues/189)) ([14955be](https://github.com/4thel00z/pdfboss/commit/14955beb35e1d57cbc44654c90186a5519baa838))


### Bug Fixes

* **render:** composite transparency group XObjects as one object ([#190](https://github.com/4thel00z/pdfboss/issues/190)) ([51748fe](https://github.com/4thel00z/pdfboss/commit/51748fec35a0f3b0f8fa8c59e08aff57d3563fd4))

## [2.4.0](https://github.com/4thel00z/pdfboss/compare/v2.3.0...v2.4.0) (2026-09-11)


### Features

* **py:** interactive forms and the catalog readers in the Python bindings ([#183](https://github.com/4thel00z/pdfboss/issues/183)) ([2f36672](https://github.com/4thel00z/pdfboss/commit/2f36672971dd098e5716ca22968b02d4cae98dc7))
* read document-level structures and variable text fields (ISO 32000 batch 11) ([#179](https://github.com/4thel00z/pdfboss/issues/179)) ([9cd12fa](https://github.com/4thel00z/pdfboss/commit/9cd12fae26379f7c69a69da22266e441b4fc468c))


### Bug Fixes

* CFF built-in encodings, standard-14 span widths, FontBBox span boxes ([#185](https://github.com/4thel00z/pdfboss/issues/185)) ([2aba07c](https://github.com/4thel00z/pdfboss/commit/2aba07c27cc184538f504f78cc18343b9792d6a0))
* **py:** copy bytes arguments as one buffer, not element by element ([#187](https://github.com/4thel00z/pdfboss/issues/187)) ([d778e24](https://github.com/4thel00z/pdfboss/commit/d778e246eb0b18a2f0f33a2356b1919e19317265))

## [2.3.0](https://github.com/4thel00z/pdfboss/compare/v2.2.0...v2.3.0) (2026-09-10)


### Features

* read interactive forms: the AcroForm dictionary, the field tree and every field type ([#173](https://github.com/4thel00z/pdfboss/issues/173)) ([9be3123](https://github.com/4thel00z/pdfboss/commit/9be3123f70467601d4997f797d877af78488b7b3))
* **render:** annotation appearances without /AP, flags and link borders (ISO 32000 rows 12.5.x) ([#175](https://github.com/4thel00z/pdfboss/issues/175)) ([31f0ffa](https://github.com/4thel00z/pdfboss/commit/31f0ffad7e14d5fbb9087496d928a5cdd342036f))


### Documentation

* **failure-modes:** name the annotation evidence after its squash hash 31f0ffa ([#178](https://github.com/4thel00z/pdfboss/issues/178)) ([eaa766d](https://github.com/4thel00z/pdfboss/commit/eaa766d69ef2ff8e519d68ef68806ea561896aec))

## [2.2.0](https://github.com/4thel00z/pdfboss/compare/v2.1.0...v2.2.0) (2026-09-10)


### Features

* tagged-text rows, ledger corrections, catalog extensions and viewer preferences ([#170](https://github.com/4thel00z/pdfboss/issues/170)) ([086a793](https://github.com/4thel00z/pdfboss/commit/086a793bff010a962e7e43b6ac64bb646dd310ae))
* **text:** highlight flag, text markup annotations and box metrics on spans ([#176](https://github.com/4thel00z/pdfboss/issues/176)) ([7fcf37a](https://github.com/4thel00z/pdfboss/commit/7fcf37a1563c489fd853e828a0e48e4a17b5ca05))


### Documentation

* **failure-modes:** name the cmap-selection evidence after its squash hash b0cb5d3 ([#171](https://github.com/4thel00z/pdfboss/issues/171)) ([7dad97a](https://github.com/4thel00z/pdfboss/commit/7dad97a6fecd833c8b9d07439a7c7d919da7dd59))

## [2.1.0](https://github.com/4thel00z/pdfboss/compare/v2.0.0...v2.1.0) (2026-09-08)


### Features

* **core:** read name trees, destinations, the outline, page labels and embedded files ([#164](https://github.com/4thel00z/pdfboss/issues/164)) ([d422059](https://github.com/4thel00z/pdfboss/commit/d4220596af7b31e13f53921c9c60602bef6d2a9c))
* **iso32000:** Lean-checked ISO 32000 conformance gate ([#159](https://github.com/4thel00z/pdfboss/issues/159)) ([9bf1ee9](https://github.com/4thel00z/pdfboss/commit/9bf1ee9740fbc371eefa3e37479a88c586878395))
* structure attributes, table spans, code spans, block quotes and figure blocks from the tree ([#169](https://github.com/4thel00z/pdfboss/issues/169)) ([9dde8ef](https://github.com/4thel00z/pdfboss/commit/9dde8ef4e99d05ef1b33c56e26764d9a8551323c))
* structure types and tagged blocks in Markdown, /Alt and /Lang on spans ([#168](https://github.com/4thel00z/pdfboss/issues/168)) ([a28bf87](https://github.com/4thel00z/pdfboss/commit/a28bf87afa11db2d5109964426169188ab5e0604))
* Symbol and ZapfDingbats encodings, TrueType cmap selection, ActualText and artifacts ([#167](https://github.com/4thel00z/pdfboss/issues/167)) ([b0cb5d3](https://github.com/4thel00z/pdfboss/commit/b0cb5d3ce1e565e862183b2b7c475fccec82f3c9))


### Bug Fixes

* **render:** ISO 32000 rows 7.4.8, 8.6.6.4, 9.7.4.2 and 7.9.4 ([#161](https://github.com/4thel00z/pdfboss/issues/161)) ([c61139f](https://github.com/4thel00z/pdfboss/commit/c61139f75df7af979e78f32464d31edc392d7c28))
* **render:** line caps, joins, miter limit and degenerate subpaths ([#162](https://github.com/4thel00z/pdfboss/issues/162)) ([0735882](https://github.com/4thel00z/pdfboss/commit/07358823bb0ce7cd3e07e7fc346d7b94b8f253fd))
* **render:** text rendering modes, image interpolation, default colour spaces and matte ([#163](https://github.com/4thel00z/pdfboss/issues/163)) ([6b19fba](https://github.com/4thel00z/pdfboss/commit/6b19fba5439d1363daa60c592d526272d7f6bfeb))


### Documentation

* **failure-modes:** images of the catalog readers merged in d422059 ([#166](https://github.com/4thel00z/pdfboss/issues/166)) ([a40dfe2](https://github.com/4thel00z/pdfboss/commit/a40dfe23bba2c03bed026c6e9e77275259f8eac1))

## [2.0.0](https://github.com/4thel00z/pdfboss/compare/v1.2.0...v2.0.0) (2026-09-03)


### ⚠ BREAKING CHANGES

* extract_text, extract_markdown, extract_page_markdown, extract_spans and their _reporting, _cached and _with twins take a ReadingOrder; document_layout and document_layout_with_rulings take a per-page order.

### Features

* **render:** paint bold sans substitutes with static Arimo bold faces ([#150](https://github.com/4thel00z/pdfboss/issues/150)) ([5685da3](https://github.com/4thel00z/pdfboss/commit/5685da3f2bf6e411a6e9f440586d823dfac750ac))
* selectable reading order on every extraction entry point ([#154](https://github.com/4thel00z/pdfboss/issues/154)) ([cf22c92](https://github.com/4thel00z/pdfboss/commit/cf22c928a4e9466fba7e2ea1f91db0fb1caa3cdc))
* **write:** AES-256 encrypt and decrypt (P4 PR D1) ([#158](https://github.com/4thel00z/pdfboss/issues/158)) ([cb4dbcd](https://github.com/4thel00z/pdfboss/commit/cb4dbcdd9a91d1ddeebcf411a4986791617e4173))
* **write:** Importer and the assembly verbs (P4 PR B) ([#155](https://github.com/4thel00z/pdfboss/issues/155)) ([6e66fdc](https://github.com/4thel00z/pdfboss/commit/6e66fdc54b057df8dc7deb8bade297003e3b29e9))
* **write:** overlay command with under placement (P4 PR C) ([#157](https://github.com/4thel00z/pdfboss/issues/157)) ([ca45d8d](https://github.com/4thel00z/pdfboss/commit/ca45d8def8e6bdb5ad7a9fc0aecec41e9b5bd025))
* **write:** public Update with incremental append (P4 PR A) ([#153](https://github.com/4thel00z/pdfboss/issues/153)) ([abe3cc3](https://github.com/4thel00z/pdfboss/commit/abe3cc39e645564974ecc1d4bc6dfa47223e7429))

## [1.2.0](https://github.com/4thel00z/pdfboss/compare/v1.1.0...v1.2.0) (2026-08-31)


### Features

* **cli:** coverage minimap on stderr for ranged HTTP opens ([#143](https://github.com/4thel00z/pdfboss/issues/143)) ([c368201](https://github.com/4thel00z/pdfboss/commit/c368201377996a4a9c30b630cbe3aa926eb71d95))


### Performance Improvements

* **output:** group lines once, skip the scan for repeated baselines ([#144](https://github.com/4thel00z/pdfboss/issues/144)) ([96f3135](https://github.com/4thel00z/pdfboss/commit/96f31355faad0fbc3d36e649c0fce28a29783e32))


### Documentation

* re-measure every benchmark table on main with the content-order engine ([#148](https://github.com/4thel00z/pdfboss/issues/148)) ([d1ac900](https://github.com/4thel00z/pdfboss/commit/d1ac9005265f6b80d213a340a309120f25692eef))
* **skill:** refresh the bundled skill, mirror it for skills.sh discovery ([#147](https://github.com/4thel00z/pdfboss/issues/147)) ([7da253f](https://github.com/4thel00z/pdfboss/commit/7da253fdfc0d8dac0bf41b384c63de1a3f8a14c6))

## [1.1.0](https://github.com/4thel00z/pdfboss/compare/v1.0.0...v1.1.0) (2026-08-31)


### Features

* content-order text extraction, Type 1 program encodings, watermarking ([#139](https://github.com/4thel00z/pdfboss/issues/139)) ([d5c27b1](https://github.com/4thel00z/pdfboss/commit/d5c27b192ab31af72cd62ca8cc471c556a6b4cb3))
* **render:** jpeg output with an in-tree baseline encoder ([#138](https://github.com/4thel00z/pdfboss/issues/138)) ([#141](https://github.com/4thel00z/pdfboss/issues/141)) ([7734b82](https://github.com/4thel00z/pdfboss/commit/7734b827afbdda0f5556d6c629815af91d4f6e18))
* **render:** ppm and bmp output formats next to png ([#134](https://github.com/4thel00z/pdfboss/issues/134)) ([fc2398a](https://github.com/4thel00z/pdfboss/commit/fc2398a1af8846cdc4f63885cdb3395d772d7790))


### Documentation

* book theme matching pdfboss.dev ([9b25db2](https://github.com/4thel00z/pdfboss/commit/9b25db2e899cf0a145d954affb13f395b3513946))
* serve the book at pdfboss.dev/docs, keyword crate metadata ([#135](https://github.com/4thel00z/pdfboss/issues/135)) ([c4b55ae](https://github.com/4thel00z/pdfboss/commit/c4b55ae019c83be5870c40570f574d65437a911b))

## [1.0.0](https://github.com/4thel00z/pdfboss/compare/v0.25.0...v1.0.0) (2026-08-30)


### ⚠ BREAKING CHANGES

* **aio:** pdfboss_aio::Error::RangeUnsupported is removed; range-less servers now open successfully via a single full download.

### Features

* **aio:** adaptive miss batching, 5xx retry, fallback progress bar ([#131](https://github.com/4thel00z/pdfboss/issues/131)) ([f89c179](https://github.com/4thel00z/pdfboss/commit/f89c179b58d00ea1d00d0abccc01e44a69dc5f32))
* **aio:** fall back to one full download when the server ignores Range ([#123](https://github.com/4thel00z/pdfboss/issues/123)) ([fd35379](https://github.com/4thel00z/pdfboss/commit/fd353794a916794432c59d28d63ad3dc23ccdd1d))
* **tui:** y e element and y m markdown yanks, alt+arrow resizing ([#127](https://github.com/4thel00z/pdfboss/issues/127)) ([27ddcce](https://github.com/4thel00z/pdfboss/commit/27ddccec335182a2b94de1fae5b86ce44f7924b8))
* **tui:** yank menu copying query, command, hexdump, bytes, value, obj ref ([#122](https://github.com/4thel00z/pdfboss/issues/122)) ([932d821](https://github.com/4thel00z/pdfboss/commit/932d821469d4a5e7e5f5479cf4ce5658e8bd29e6))


### Bug Fixes

* **tui:** active preview and markdown panes follow the selection ([#126](https://github.com/4thel00z/pdfboss/issues/126)) ([dc471c2](https://github.com/4thel00z/pdfboss/commit/dc471c23724cf4a833d6e9644fbc40a256631ad5))


### Performance Improvements

* **core:** skip whitespace once per token, compose operands from raw tokens ([#128](https://github.com/4thel00z/pdfboss/issues/128)) ([d5e6f6f](https://github.com/4thel00z/pdfboss/commit/d5e6f6f0bc91f2b46669821cfd982e30217ebdbd))
* **render:** tokenize once into a buffered stream, look deflate codes up directly ([#129](https://github.com/4thel00z/pdfboss/issues/129)) ([9bfa5cf](https://github.com/4thel00z/pdfboss/commit/9bfa5cf53d548c664fb16021cf0923b3a84e526e))
* **text:** pull-parse content operators, lex numeric runs in one pass ([#130](https://github.com/4thel00z/pdfboss/issues/130)) ([fadc5fb](https://github.com/4thel00z/pdfboss/commit/fadc5fb7907a405d465687c794bcea7e5ac782e7))


### Documentation

* re-measure the README benchmarks at 1.0.0 ([#132](https://github.com/4thel00z/pdfboss/issues/132)) ([cfe4c08](https://github.com/4thel00z/pdfboss/commit/cfe4c08ad36e2d3f5524b89de5dee3cdfb644679))

## [0.25.0](https://github.com/4thel00z/pdfboss/compare/v0.24.0...v0.25.0) (2026-08-28)


### Features

* **cli:** bundled Claude Code skill and pdfboss skill install ([#120](https://github.com/4thel00z/pdfboss/issues/120)) ([6ef6df3](https://github.com/4thel00z/pdfboss/commit/6ef6df37661c3cb3386cacef0ae7652798224815))
* **tui:** resize the panes with Ctrl+Shift+arrows ([#118](https://github.com/4thel00z/pdfboss/issues/118)) ([5ed6f4c](https://github.com/4thel00z/pdfboss/commit/5ed6f4c16dacd7b6008425e53f18e193a085e4cc))


### Documentation

* remove every em dash from the book and README ([#117](https://github.com/4thel00z/pdfboss/issues/117)) ([b73cfea](https://github.com/4thel00z/pdfboss/commit/b73cfea62a749c524c68a63350d4afcd09efb437))

## [0.24.0](https://github.com/4thel00z/pdfboss/compare/v0.23.0...v0.24.0) (2026-08-28)


### Features

* **write:** composition layer — element vocabulary, document slots, pdfboss.write, create manifest ([#112](https://github.com/4thel00z/pdfboss/issues/112)) ([67e2229](https://github.com/4thel00z/pdfboss/commit/67e22290eb04d2138a0a7439f2190d851a52f922))


### Performance Improvements

* **render:** extend deflate matches a word at a time, reuse the hash table across the two passes ([#114](https://github.com/4thel00z/pdfboss/issues/114)) ([0d61430](https://github.com/4thel00z/pdfboss/commit/0d61430b124edbfad5abd111eb58a1bda99ff3ff))


### Documentation

* close the doc-gap audit findings ([#113](https://github.com/4thel00z/pdfboss/issues/113)) ([98f61e5](https://github.com/4thel00z/pdfboss/commit/98f61e56cb96b64c7e40fd3a743335d5e3e2c6e8))
* cover the composition layer in the book ([#116](https://github.com/4thel00z/pdfboss/issues/116)) ([bd80e34](https://github.com/4thel00z/pdfboss/commit/bd80e3469635d1f9f317ab2623def241dfc4cbd4))

## [0.23.0](https://github.com/4thel00z/pdfboss/compare/v0.22.0...v0.23.0) (2026-08-28)


### Features

* default fonts=full when substitute faces are available; scope RenderCache to options ([#111](https://github.com/4thel00z/pdfboss/issues/111)) ([1876742](https://github.com/4thel00z/pdfboss/commit/187674240af24e73c9db855a90247ee94522aa4d))


### Bug Fixes

* **render:** restore text state on Q; keep deep-CMYK hue ([#108](https://github.com/4thel00z/pdfboss/issues/108)) ([2ddb64f](https://github.com/4thel00z/pdfboss/commit/2ddb64fbcb533f6d70d60310f3a70ffbb96d4787))


### Performance Improvements

* **text:** iterate a show string's codes instead of collecting them, size the span text up front ([#110](https://github.com/4thel00z/pdfboss/issues/110)) ([649f384](https://github.com/4thel00z/pdfboss/commit/649f384487f1519da2d22dcc943d2fda1e47130a))


### Documentation

* mdBook user guide, Pages deploy, README refresh ([#103](https://github.com/4thel00z/pdfboss/issues/103)) ([6a438d2](https://github.com/4thel00z/pdfboss/commit/6a438d2043c6af4b203257b72fca9a677da841ec))
* rename the failure-mode images to the squash hash that landed on main ([8470e8f](https://github.com/4thel00z/pdfboss/commit/8470e8f05686969db604de60e70b3e349087df53))

## [0.22.0](https://github.com/4thel00z/pdfboss/compare/v0.21.1...v0.22.0) (2026-08-28)


### Features

* markdown → PDF composition with CSS themes (create md, pdfboss.md.to_pdf) ([#105](https://github.com/4thel00z/pdfboss/issues/105)) ([7ffe233](https://github.com/4thel00z/pdfboss/commit/7ffe2337e8865f6f3ce9989e3b4eb816abc397cc))


### Performance Improvements

* **text:** move layout assembly's lines instead of cloning them, group spans into lines once ([#106](https://github.com/4thel00z/pdfboss/issues/106)) ([2ede975](https://github.com/4thel00z/pdfboss/commit/2ede97532b270249fd3ff4303596d0e129f22a1e))
* **text:** resolve a resource category dictionary once per walk, not once per operator ([#102](https://github.com/4thel00z/pdfboss/issues/102)) ([50ce6dd](https://github.com/4thel00z/pdfboss/commit/50ce6dda43f67b11c3d951fa10685eb00abbf22d))


### Documentation

* re-measure the README benchmarks at 0.22.0 ([#107](https://github.com/4thel00z/pdfboss/issues/107)) ([1adce73](https://github.com/4thel00z/pdfboss/commit/1adce730f57432a4254279e4ee567dd9fb473812))

## [0.21.1](https://github.com/4thel00z/pdfboss/compare/v0.21.0...v0.21.1) (2026-08-27)


### Performance Improvements

* **render:** sweep a repeating glyph's coverage once per baseline, replay it per occurrence ([#99](https://github.com/4thel00z/pdfboss/issues/99)) ([#100](https://github.com/4thel00z/pdfboss/issues/100)) ([87b14b8](https://github.com/4thel00z/pdfboss/commit/87b14b8f922d219677828bde5a15354d370d11ab))

## [0.21.0](https://github.com/4thel00z/pdfboss/compare/v0.20.0...v0.21.0) (2026-08-27)


### Features

* **render:** embedded-image extraction — extract_page_images, Python extract_images, images CLI ([#98](https://github.com/4thel00z/pdfboss/issues/98)) ([174a8fb](https://github.com/4thel00z/pdfboss/commit/174a8fbb21999bdac6b7963cbca2953c7c28fcbe))


### Performance Improvements

* **render:** parse an ICCBased profile once per render, not once per operator ([#96](https://github.com/4thel00z/pdfboss/issues/96)) ([23309ec](https://github.com/4thel00z/pdfboss/commit/23309ecba627851d078249480e894e74a2eace69))

## [0.20.0](https://github.com/4thel00z/pdfboss/compare/v0.19.1...v0.20.0) (2026-08-27)


### Features

* **write:** PDF creation suite — pdfboss-write crate, async parity, create CLI ([#94](https://github.com/4thel00z/pdfboss/issues/94)) ([da62e42](https://github.com/4thel00z/pdfboss/commit/da62e42f71d27bed638e6d4c0e78f81d8a29ffaa))


### Bug Fixes

* **core:** run SHA-2 compressions on the CPU's SHA instructions ([#87](https://github.com/4thel00z/pdfboss/issues/87)) ([ffff442](https://github.com/4thel00z/pdfboss/commit/ffff4429d66debd882c853f940f5430d22cad29a))


### Performance Improvements

* **core:** take the token and font hot paths off the allocator ([#89](https://github.com/4thel00z/pdfboss/issues/89)) ([df12438](https://github.com/4thel00z/pdfboss/commit/df12438399ec2703dd1b55688650d6731ec16e01))
* **render:** cross-page font cache, sampled Huffman counting, vector composite ([#93](https://github.com/4thel00z/pdfboss/issues/93)) ([#95](https://github.com/4thel00z/pdfboss/issues/95)) ([04903fe](https://github.com/4thel00z/pdfboss/commit/04903fe653ab6193fbfae4732a4621ba394a33bc))
* **render:** specialized PNG encoder and shared-document page renders ([#92](https://github.com/4thel00z/pdfboss/issues/92)) ([191b43a](https://github.com/4thel00z/pdfboss/commit/191b43a23579a9ae4a81806d8a1e9e96a7bce79c))
* **text:** match decorations through a sorted y-band, not every ruling ([#90](https://github.com/4thel00z/pdfboss/issues/90)) ([9c4476a](https://github.com/4thel00z/pdfboss/commit/9c4476af45977cf4d37ec08f20fbf3c6b5721995))


### Documentation

* re-measure the README benchmarks for 0.20.0 ([#91](https://github.com/4thel00z/pdfboss/issues/91)) ([7a85eb3](https://github.com/4thel00z/pdfboss/commit/7a85eb35e830f835aaf140c9946eacd5bd49d8bb))

## [0.19.1](https://github.com/4thel00z/pdfboss/compare/v0.19.0...v0.19.1) (2026-08-26)


### Bug Fixes

* **core:** run AES rounds on the CPU's AES instructions ([#86](https://github.com/4thel00z/pdfboss/issues/86)) ([844392f](https://github.com/4thel00z/pdfboss/commit/844392fcb88bd583dfe9e38a4a26db60cf0c4649))


### Documentation

* **python:** separate stub docstrings from the following method ([9758c61](https://github.com/4thel00z/pdfboss/commit/9758c61f8f1895e9db3d8d8a86f72961a233f910))

## [0.19.0](https://github.com/4thel00z/pdfboss/compare/v0.18.0...v0.19.0) (2026-08-26)


### Features

* **text:** expose styled spans with bbox, decorations, color and page ([#83](https://github.com/4thel00z/pdfboss/issues/83)) ([9529f73](https://github.com/4thel00z/pdfboss/commit/9529f73dd03d5a19d24cde6e841b2079f0b49169))


### Bug Fixes

* **core:** step over fill before an end-of-line pattern under one-dimensional coding ([#82](https://github.com/4thel00z/pdfboss/issues/82)) ([ac63897](https://github.com/4thel00z/pdfboss/commit/ac63897989ad0bed421c38c42a4de611503eba0a))


### Documentation

* rename the failure-mode images to the squash hash that landed on main ([424cb72](https://github.com/4thel00z/pdfboss/commit/424cb726844b59e6c63d178816299642dd587716))

## [0.18.0](https://github.com/4thel00z/pdfboss/compare/v0.17.1...v0.18.0) (2026-08-26)


### Features

* **bench:** corpus-diversity quality harness and fetch scripts ([#63](https://github.com/4thel00z/pdfboss/issues/63)) ([23a22ea](https://github.com/4thel00z/pdfboss/commit/23a22ea960319d075bd5653ff9ef574320719aac))
* **bench:** parallel-throughput benchmark for render and text extraction ([#61](https://github.com/4thel00z/pdfboss/issues/61)) ([9ea6b68](https://github.com/4thel00z/pdfboss/commit/9ea6b68b58937f6099b6742d655862791a7c0637))
* **bench:** robustness and peak-memory benchmarks on a subprocess-isolation harness ([#60](https://github.com/4thel00z/pdfboss/issues/60)) ([aaaba1a](https://github.com/4thel00z/pdfboss/commit/aaaba1a4ddf1b36a8cfc0c58b6b9739958affa27))
* **bench:** visual-fidelity score against a reference rasterizer ([#59](https://github.com/4thel00z/pdfboss/issues/59)) ([9002b9a](https://github.com/4thel00z/pdfboss/commit/9002b9a0549996a3374a876b9e57db22828b8a9e))
* close the biggest table and heading extraction gaps ([#73](https://github.com/4thel00z/pdfboss/issues/73)) ([5fa9516](https://github.com/4thel00z/pdfboss/commit/5fa951660b9447a49950921ec74f471b57c6bc53))
* **core:** complete the JBIG2 segment type table ([#79](https://github.com/4thel00z/pdfboss/issues/79)) ([3d8ea7b](https://github.com/4thel00z/pdfboss/commit/3d8ea7b7dc5db6641262fbbbef876a582168827d))
* **core:** expose the bleed, trim and art boxes on every page ([#81](https://github.com/4thel00z/pdfboss/issues/81)) ([24095c8](https://github.com/4thel00z/pdfboss/commit/24095c806c0e01353fb63e27863ee674c70460a9))
* honor optional content (ISO 32000-1 §8.11) in rendering and extraction ([#65](https://github.com/4thel00z/pdfboss/issues/65)) ([03dcb08](https://github.com/4thel00z/pdfboss/commit/03dcb082c2eff25c187aa76ae1c242c0e70aeaf1))
* interpret ICC profiles and the CIE colour families ([#70](https://github.com/4thel00z/pdfboss/issues/70)) ([642bfbf](https://github.com/4thel00z/pdfboss/commit/642bfbfcda85ce08e11a90453594d1dc0a330818))
* JPX ICC profiles, exact sYCC, and round-to-nearest depth normalization ([#75](https://github.com/4thel00z/pdfboss/issues/75)) ([00dbac7](https://github.com/4thel00z/pdfboss/commit/00dbac7b4ebf08d7ee4a3951368522f916a25a35))
* predefined and embedded CID CMaps with vertical writing ([#71](https://github.com/4thel00z/pdfboss/issues/71)) ([e5e0655](https://github.com/4thel00z/pdfboss/commit/e5e065535732a37f6375b2efedd8059a6fc913f1))
* **render:** composite shadings through blend modes and soft masks ([#67](https://github.com/4thel00z/pdfboss/issues/67)) ([4d00be9](https://github.com/4thel00z/pdfboss/commit/4d00be99054fbe2085addfc5de33b8c16eca01c5))
* **render:** non-separable blend modes and /SMask transfer functions ([#69](https://github.com/4thel00z/pdfboss/issues/69)) ([fc224b9](https://github.com/4thel00z/pdfboss/commit/fc224b91c688b27fc4dec099bdcfb3bd3d822cde))
* **render:** paint mesh and function-based shadings (types 1, 4-7) ([#68](https://github.com/4thel00z/pdfboss/issues/68)) ([f505ebd](https://github.com/4thel00z/pdfboss/commit/f505ebdee7316764b4df60041a8f892774df8f86))
* **render:** per-glyph substitute fallback and Standard encoding for nonsymbolic substitutes ([#64](https://github.com/4thel00z/pdfboss/issues/64)) ([fab4032](https://github.com/4thel00z/pdfboss/commit/fab40321db2bf062d4caeecf24c97cb6223b8d52))
* **render:** PostScript calculator functions, multi-input evaluation, DeviceN tints ([#66](https://github.com/4thel00z/pdfboss/issues/66)) ([4ad0778](https://github.com/4thel00z/pdfboss/commit/4ad0778fc8528fe9106e3c8abdc62d8ca3d22efb))


### Bug Fixes

* **render:** carry the RenderOptions oc field into the fallback tests ([#77](https://github.com/4thel00z/pdfboss/issues/77)) ([3e16776](https://github.com/4thel00z/pdfboss/commit/3e16776d12cee01be2b4f2f968f4106825ac23aa))


### Documentation

* apply the PR-claim audit's citation corrections ([#78](https://github.com/4thel00z/pdfboss/issues/78)) ([f819ab1](https://github.com/4thel00z/pdfboss/commit/f819ab1fbf8c2377e2f312b4068ed294da7d4b0c))
* **bench:** tighten the benchmark prose ([#74](https://github.com/4thel00z/pdfboss/issues/74)) ([c8abb69](https://github.com/4thel00z/pdfboss/commit/c8abb69c21a86951398b2bcb8094889bafab8fe7))
* **core:** describe membership visibility instead of linking a private item ([#76](https://github.com/4thel00z/pdfboss/issues/76)) ([e46b505](https://github.com/4thel00z/pdfboss/commit/e46b505f5de546e2be2c387e7f405486c14b6885))
* fold the README's deep-dive prose into collapsibles ([#80](https://github.com/4thel00z/pdfboss/issues/80)) ([55e3d24](https://github.com/4thel00z/pdfboss/commit/55e3d246ec3a1ac4f956655107fa200555c2e75b))

## [0.17.1](https://github.com/4thel00z/pdfboss/compare/v0.17.0...v0.17.1) (2026-08-24)


### Bug Fixes

* **render:** stroke pen geometry, bilevel minification, and Tr modes ([#55](https://github.com/4thel00z/pdfboss/issues/55)) ([1b20769](https://github.com/4thel00z/pdfboss/commit/1b20769a2756f5261f62f2b39e751d0e167eb903))

## [0.17.0](https://github.com/4thel00z/pdfboss/compare/v0.16.0...v0.17.0) (2026-08-22)


### Features

* **render:** configurable PNG encode compression ([#48](https://github.com/4thel00z/pdfboss/issues/48)) ([20fd226](https://github.com/4thel00z/pdfboss/commit/20fd2266572681601c48ab280925fdaee58b51f4))


### Bug Fixes

* **render:** evaluate Separation tint transforms instead of approximating ink ([#53](https://github.com/4thel00z/pdfboss/issues/53)) ([ce6d7c2](https://github.com/4thel00z/pdfboss/commit/ce6d7c227046c67d802b5075c65c3756e686dd95))
* replace constant-size chunks_exact with as_chunks ([#54](https://github.com/4thel00z/pdfboss/issues/54)) ([591d9df](https://github.com/4thel00z/pdfboss/commit/591d9df86209795f740f15b7c11d32dd2694b11f))


### Performance Improvements

* **render:** cache loaded patterns across paints on a page ([#49](https://github.com/4thel00z/pdfboss/issues/49)) ([578f62c](https://github.com/4thel00z/pdfboss/commit/578f62c978dcd9a2129f1122e52c41b8b8d40362))
* **render:** rework the rasterizer's hot paths for byte-identical output ([#50](https://github.com/4thel00z/pdfboss/issues/50)) ([5451237](https://github.com/4thel00z/pdfboss/commit/5451237f853365722940b0e3c0fc60589725211e))


### Documentation

* refresh the render benchmark after the paint gaps closed ([#45](https://github.com/4thel00z/pdfboss/issues/45)) ([d1cc516](https://github.com/4thel00z/pdfboss/commit/d1cc51680b50bb5e0ce9a9ef74ba31051a378797))
* refresh the render benchmark after the rasterizer rework ([#51](https://github.com/4thel00z/pdfboss/issues/51)) ([1ea1d56](https://github.com/4thel00z/pdfboss/commit/1ea1d565ad4cff165f6d05ff42e4ba5ed95af86e))

## [0.16.0](https://github.com/4thel00z/pdfboss/compare/v0.15.0...v0.16.0) (2026-08-11)


### Features

* open password-protected documents ([#39](https://github.com/4thel00z/pdfboss/issues/39)) ([08eeb78](https://github.com/4thel00z/pdfboss/commit/08eeb78911b79c9728364522d0b6579e9463dd0a))
* **render:** advance text through metrics-only fonts at every tier ([#35](https://github.com/4thel00z/pdfboss/issues/35)) ([378417d](https://github.com/4thel00z/pdfboss/commit/378417dff0adfac8b01e8e3bd92004be134559e0))
* **render:** apply image and group soft masks ([#44](https://github.com/4thel00z/pdfboss/issues/44)) ([11313d3](https://github.com/4thel00z/pdfboss/commit/11313d3b596f00a2d61e198bfcf2589c2b27c677))
* **render:** paint annotation normal appearances ([#36](https://github.com/4thel00z/pdfboss/issues/36)) ([41d7784](https://github.com/4thel00z/pdfboss/commit/41d7784910791fd243bb2b1e90881aa05111e28f))
* **render:** paint axial and radial shadings ([#37](https://github.com/4thel00z/pdfboss/issues/37)) ([f01dd87](https://github.com/4thel00z/pdfboss/commit/f01dd87378b3c142f5e83b137ad322319b6936c9))
* **render:** paint the separable blend modes ([#40](https://github.com/4thel00z/pdfboss/issues/40)) ([fc9afe7](https://github.com/4thel00z/pdfboss/commit/fc9afe7324a55d318f56ecda51c1cdad882a2686))


### Documentation

* close the README's benchmark and staleness gaps ([#34](https://github.com/4thel00z/pdfboss/issues/34)) ([79c15fc](https://github.com/4thel00z/pdfboss/commit/79c15fcfca5bd2537dba19adacbc37b95b0e5535))

## [0.15.0](https://github.com/4thel00z/pdfboss/compare/v0.14.0...v0.15.0) (2026-08-10)


### Performance Improvements

* faster text and markdown extraction with byte-identical output ([#29](https://github.com/4thel00z/pdfboss/issues/29)) ([9f80ee8](https://github.com/4thel00z/pdfboss/commit/9f80ee83338c2c483ed56b4bc2810d6833ace50b))


### Documentation

* score the Markdown adapter and restate the README plainly ([#30](https://github.com/4thel00z/pdfboss/issues/30)) ([ccf12a4](https://github.com/4thel00z/pdfboss/commit/ccf12a4b0de0be2f5b28a3b294ee31b80a27c2c7))


### Miscellaneous Chores

* bump the next release to 0.15.0 ([76af0f1](https://github.com/4thel00z/pdfboss/commit/76af0f148886f3722ffca26787146f8f233c633b))

## [0.14.0](https://github.com/4thel00z/pdfboss/compare/v0.13.0...v0.14.0) (2026-08-09)


### Features

* **output:** ruled-border table detection from content-stream drawing operators ([#27](https://github.com/4thel00z/pdfboss/issues/27)) ([ea2f937](https://github.com/4thel00z/pdfboss/commit/ea2f9374b6b00951f3a83caa4fd49162c28c0b85))
* **tui:** markdown preview pane behind the m key ([#25](https://github.com/4thel00z/pdfboss/issues/25)) ([7819654](https://github.com/4thel00z/pdfboss/commit/7819654d010c5d696b3f23fc830564e577580949))

## [0.13.0](https://github.com/4thel00z/pdfboss/compare/v0.12.1...v0.13.0) (2026-08-09)


### Features

* **output:** pdfboss-output crate with Text and Markdown adapters ([#24](https://github.com/4thel00z/pdfboss/issues/24)) ([2e9edba](https://github.com/4thel00z/pdfboss/commit/2e9edba5a9753df3f51cb630ace55752ba5fe454))
* **text:** column-major reading order, shrunk-glue word gaps, AGL glyph names ([#22](https://github.com/4thel00z/pdfboss/issues/22)) ([cf6ed0f](https://github.com/4thel00z/pdfboss/commit/cf6ed0f04d8052f08d6d8bee08d725dbd5b0699a))

## [0.12.1](https://github.com/4thel00z/pdfboss/compare/v0.12.0...v0.12.1) (2026-07-31)


### Bug Fixes

* close every leak the chokepoint review found ([#20](https://github.com/4thel00z/pdfboss/issues/20)) ([2dce5eb](https://github.com/4thel00z/pdfboss/commit/2dce5ebc4b06da0306c531d5db92bebf3ce62d1d))

## [0.12.0](https://github.com/4thel00z/pdfboss/compare/v0.11.0...v0.12.0) (2026-07-31)


### Features

* cleanroom JPEG 2000 decoder for JPXDecode image streams ([b8962d7](https://github.com/4thel00z/pdfboss/commit/b8962d72474ede11a58b9c6cc1c9b41dc4337198))

## [0.11.0](https://github.com/4thel00z/pdfboss/compare/v0.10.0...v0.11.0) (2026-07-30)


### Features

* **render:** report codes that resolve to no glyph ([6a4598a](https://github.com/4thel00z/pdfboss/commit/6a4598aaf6353e1efe8db5f6cdf60104110b285e))


### Bug Fixes

* **render:** claim gid 0 for .notdef in every Type1 font ([bfe5c70](https://github.com/4thel00z/pdfboss/commit/bfe5c70e44a1240388f7aae4ee2d5a4713c5a529))

## [0.10.0](https://github.com/4thel00z/pdfboss/compare/v0.9.0...v0.10.0) (2026-07-30)


### Features

* **py:** give the async document the same bulk page fan-out ([f71099c](https://github.com/4thel00z/pdfboss/commit/f71099c1f7765d1c15ffcd38116101ec588c8b09))

## [0.9.0](https://github.com/4thel00z/pdfboss/compare/v0.8.0...v0.9.0) (2026-07-30)


### Features

* **aio:** decrypt empty-password files, closing divergence A1 ([46bfbca](https://github.com/4thel00z/pdfboss/commit/46bfbcac9d4bce9484909b743eb1c841fbb0b847))
* **aio:** pages and every shared algorithm over the async document ([767286c](https://github.com/4thel00z/pdfboss/commit/767286c8a9cab6cfc0a8b7b7d40f3e24dfd9ad21))
* **core:** add a synchronous object-source trait ([d76238a](https://github.com/4thel00z/pdfboss/commit/d76238a3627adfd04ea53ffded6f2fea36d7932f))
* **core:** add an asynchronous object-source trait and its synchronous driver ([36f2943](https://github.com/4thel00z/pdfboss/commit/36f2943a93a3d5bc1eba96f5a39df87c01b9a103))
* **core:** build a page from already-resolved attributes ([c84e913](https://github.com/4thel00z/pdfboss/commit/c84e9133759c23450c0848a352f038a2db971875))
* **core:** decode an immediate generic refinement region segment ([651b3ea](https://github.com/4thel00z/pdfboss/commit/651b3ea488f39ee928e2f0e0cda6bf2583dabebe))
* **core:** make a reference to an async source a source ([73d973a](https://github.com/4thel00z/pdfboss/commit/73d973af814aa213da97a1cfd7195784bfd89b36))
* **core:** make the standard-handler decryptor public ([8e17293](https://github.com/4thel00z/pdfboss/commit/8e17293e2642c5a26f07415733a4dabc249e545a))
* **core:** share one implementation of page defaulting ([5a3110a](https://github.com/4thel00z/pdfboss/commit/5a3110abb2cb58a69955086d40b57b253e3f3d82))
* **core:** share one page-content implementation between both APIs ([1d0dde3](https://github.com/4thel00z/pdfboss/commit/1d0dde3c5791b6b3eca4896c9649bf0fb8d8ce8f))
* **py:** the full async page surface, at parity with the sync one ([60f3a8f](https://github.com/4thel00z/pdfboss/commit/60f3a8f0dbb0003e74fc8ef701b3bd57e5bec3e2))
* **render:** render any page from any object source ([829ca44](https://github.com/4thel00z/pdfboss/commit/829ca442b03f9cf9a706eca1db6f75f0eacd1f79))
* **text:** extract text and spans from any object source ([ef030da](https://github.com/4thel00z/pdfboss/commit/ef030dae609290048f94502bcc607d0a810e2fbe))


### Bug Fixes

* **core:** dedupe the resolve loop and harden the blocking driver ([d1dee70](https://github.com/4thel00z/pdfboss/commit/d1dee707ee9edb881244fe10d41649bd98e29b97))
* **core:** drain a stranded unpark token and document what cannot be drained ([004db34](https://github.com/4thel00z/pdfboss/commit/004db3430878d38abc5214f3e915e5e205f7e77f))
* **core:** drive the shared implementation with a real blocking driver ([3e038df](https://github.com/4thel00z/pdfboss/commit/3e038df883a2ddc0624101a7f5e6b516ba8d1a51))
* **text:** look a form's resources up along the chain ([662115c](https://github.com/4thel00z/pdfboss/commit/662115cff30d0476d1ffdf2860a249fb6354d671))


### Performance Improvements

* fan every page out across the cores ([a8154b0](https://github.com/4thel00z/pdfboss/commit/a8154b0b2e4a56d19b954765d6d09c5dbfe04164))
* **py:** let per-page calls run in parallel from the caller's threads ([cafc96f](https://github.com/4thel00z/pdfboss/commit/cafc96f384e8c20057cda0e1d87559870bc76b04))
* **text:** stop cloning the font handle on every shown string ([97253fe](https://github.com/4thel00z/pdfboss/commit/97253fec399c9100f87b9c6347901e70d43041f4))


### Documentation

* **core:** pin the source-ownership rule for shared algorithms ([b79a575](https://github.com/4thel00z/pdfboss/commit/b79a5751a83a49534526f11c0319ed0fe88e726e))
* correct what the renderer actually paints ([df39f5a](https://github.com/4thel00z/pdfboss/commit/df39f5ada9a997cc4b0d3c785eae8e7ceb0b5f77))
* remeasure both benchmarks ([bc639bb](https://github.com/4thel00z/pdfboss/commit/bc639bbc66dc07f293d36b3897d8873bd4fc7ae9))
* remeasure both benchmarks on an idle machine ([9e1580e](https://github.com/4thel00z/pdfboss/commit/9e1580e33ae0241fae271ce61bbce744c1cf8f28))

## [0.8.0](https://github.com/4thel00z/pdfboss/compare/v0.7.2...v0.8.0) (2026-07-29)


### Features

* **core:** add generic refinement region decoding, not yet reachable ([554c340](https://github.com/4thel00z/pdfboss/commit/554c340c81fca59802da93c845e503db1b3053ee))

## [0.7.2](https://github.com/4thel00z/pdfboss/compare/v0.7.1...v0.7.2) (2026-07-28)


### Bug Fixes

* **text:** read a Windows subset's high codes instead of dropping them ([b66765b](https://github.com/4thel00z/pdfboss/commit/b66765bd57396b7dcb6059ef19085b684571372f))

## [0.7.1](https://github.com/4thel00z/pdfboss/compare/v0.7.0...v0.7.1) (2026-07-28)


### Performance Improvements

* **core:** read a generic region's reference rows as slices ([0dca72e](https://github.com/4thel00z/pdfboss/commit/0dca72e25b22acc766c45be6d37d2418e399cdbd))
* **core:** work a row at a time when composing and packing bitmaps ([5348280](https://github.com/4thel00z/pdfboss/commit/5348280b7d88bff69cec01418234da66574111d9))
* **render:** copy an opaque image pixel instead of blending it ([79671bb](https://github.com/4thel00z/pdfboss/commit/79671bbd0d63fae01afb7a046c8ce211a0b10f4f))
* **render:** sample a one-component image where it is drawn ([ad59df0](https://github.com/4thel00z/pdfboss/commit/ad59df0ad0af52e2732076e30ef27a93942657f5))


### Documentation

* remeasure the scan benchmark after the rendering work ([eb8694f](https://github.com/4thel00z/pdfboss/commit/eb8694f103b07a222d7eac0ff3b78a9d9f36e7d9))

## [0.7.0](https://github.com/4thel00z/pdfboss/compare/v0.6.0...v0.7.0) (2026-07-28)


### Features

* **core:** add the Annex B Huffman table machinery ([6789c50](https://github.com/4thel00z/pdfboss/commit/6789c50fa89a44752cd2f2a675de6c0c805214f8))
* **core:** add the standard Huffman tables ([90627f8](https://github.com/4thel00z/pdfboss/commit/90627f8057da910305481a515d603c4b68571e7d))
* **core:** decode Huffman-coded symbol dictionaries ([a68b0a5](https://github.com/4thel00z/pdfboss/commit/a68b0a5b220d07eb1074a126d5039c99cd12ad25))
* **core:** decode Huffman-coded text regions ([4947f06](https://github.com/4thel00z/pdfboss/commit/4947f06d52c3a6a67d304990be1f72d54a07c165))
* **core:** keep the Huffman tables a segment refers to ([2c79544](https://github.com/4thel00z/pdfboss/commit/2c7954419d49816c3fc070c8e597cd88a80cb313))
* **core:** parse custom Huffman table segments ([935f21a](https://github.com/4thel00z/pdfboss/commit/935f21a8ccd30aec766efc32f3b6197fe0a5bc41))


### Bug Fixes

* **core:** charge a Huffman text region for its symbol ID table ([8c6789f](https://github.com/4thel00z/pdfboss/commit/8c6789fca3365a33eff693b038affc3751204f85))
* **core:** charge for the custom tables a segment's selectors copy ([c9a5b3f](https://github.com/4thel00z/pdfboss/commit/c9a5b3fc828691f6d365455ae00e0bfc6ca0b2b4))
* **core:** charge for the symbol list a segment's referred-to names build ([e0e01cd](https://github.com/4thel00z/pdfboss/commit/e0e01cddf51f80020f525e7f1e2f1706ec39055d))
* **core:** decode a text region that assigns no symbol ID codes ([8311c5d](https://github.com/4thel00z/pdfboss/commit/8311c5d1e782d476e1e3da315e02d87a796cbfff))
* **core:** price a retained Huffman table, not only its lines ([f361927](https://github.com/4thel00z/pdfboss/commit/f361927db2a909fa6af248bfdf7eb1b0c9a8ab0f))


### Documentation

* **core:** correct the segment-syntax clause numbers ([2744597](https://github.com/4thel00z/pdfboss/commit/2744597d542052589ad9b1a50f6187f8ded43779))
* **core:** state the rule the budget's charges follow ([a2b25bd](https://github.com/4thel00z/pdfboss/commit/a2b25bd5108339c1fa9c8da452d723a49085eef8))
* say that Huffman symbol dictionaries decode ([74e446d](https://github.com/4thel00z/pdfboss/commit/74e446da14c5b409a5cc9e1716283b277231524a))
* state what JBIG2Decode covers after Huffman text regions ([7a723ad](https://github.com/4thel00z/pdfboss/commit/7a723add1f919caac952a62d080a36c41b537dc8))

## [0.6.0](https://github.com/4thel00z/pdfboss/compare/v0.5.0...v0.6.0) (2026-07-27)


### Features

* **core:** add an MSB-first bit reader for fax coding ([27ef2ba](https://github.com/4thel00z/pdfboss/commit/27ef2bae67f8f060bfc23cf33f8ad5358c04e058))
* **core:** add JBIG2 arithmetic integer decoding procedures ([ff86342](https://github.com/4thel00z/pdfboss/commit/ff86342d38c88f2b0f3c07cc1a6e69bca34a8e3a))
* **core:** add the JBIG2 bilevel bitmap and composition operators ([c60b56c](https://github.com/4thel00z/pdfboss/commit/c60b56c5829c7dbb0cd37791c279dfb2a153cd91))
* **core:** add the JBIG2 MQ arithmetic decoder ([98e85b8](https://github.com/4thel00z/pdfboss/commit/98e85b8bae71f290342c9228049faf56866c777f))
* **core:** add the T.4 run-length code tables ([36b8dae](https://github.com/4thel00z/pdfboss/commit/36b8daee8b5d8ccbc5fb49b216ef0221761faa4e))
* **core:** assemble JBIG2 pages from embedded segment streams ([0e0feb7](https://github.com/4thel00z/pdfboss/commit/0e0feb7fcf8279a7e780e7b964ba5ae4d2ddd0e0))
* **core:** decode arithmetic JBIG2 symbol dictionaries ([5208910](https://github.com/4thel00z/pdfboss/commit/5208910ad2d77c5fce088e623c6b05f06cb199f7))
* **core:** decode arithmetic JBIG2 text regions ([d12a319](https://github.com/4thel00z/pdfboss/commit/d12a319dca8fbdd9c198453b45b76cd6499930ed))
* **core:** decode CCITTFaxDecode streams ([9a96b1d](https://github.com/4thel00z/pdfboss/commit/9a96b1df7887b1314ae7cf9f51d8d4858d2074a4))
* **core:** decode JBIG2 generic regions for all four templates ([48f022b](https://github.com/4thel00z/pdfboss/commit/48f022b1e4ec881973283ef564e2631aa9e9a1e7))
* **core:** decode JBIG2Decode streams to 1-bit DeviceGray samples ([ab22639](https://github.com/4thel00z/pdfboss/commit/ab22639d6e477a69973e450834262e6229034d7e))
* **core:** decode MMR-coded JBIG2 generic regions ([3f1ab08](https://github.com/4thel00z/pdfboss/commit/3f1ab08bdb4f0f5e0bcdf00818cf05bbd0fd5020))
* **core:** decode one-dimensional and mixed fax coding ([e09b354](https://github.com/4thel00z/pdfboss/commit/e09b3549e12ac91920e92834d60acb4cf89584e5))
* **core:** decode two-dimensional fax rows ([9057070](https://github.com/4thel00z/pdfboss/commit/9057070298d5643429ba4269184e4afacc02b9fb))
* **core:** dispatch JBIG2 symbol dictionaries and text regions ([5aada44](https://github.com/4thel00z/pdfboss/commit/5aada44afbe8de5d5c7cd3571acd23f4791d597b))
* **core:** let the MQ decoder report that the coded data is spent ([dcb1696](https://github.com/4thel00z/pdfboss/commit/dcb1696bc6e7853f26bbcfd418d6061e5bd4f492))
* **core:** parse JBIG2 segment headers and embedded streams ([b95b3b8](https://github.com/4thel00z/pdfboss/commit/b95b3b83a88408786990dd934eaffc1680b7b22c))
* **render:** report images dropped during rasterization ([3b28ff7](https://github.com/4thel00z/pdfboss/commit/3b28ff7306bd2e768fbb2bce37d8d269014f9472))


### Bug Fixes

* **core:** bound facsimile decoding by each dimension, not just by area ([4088f9a](https://github.com/4thel00z/pdfboss/commit/4088f9a0f37ef26f3ae91342836ca212ae1cc538))
* **core:** bound JBIG2 decoding work with a per-stream budget ([3af8507](https://github.com/4thel00z/pdfboss/commit/3af8507a4bac7a42c4d8b5d66ff8a8551c73f55f))
* **core:** charge the work budget for every JBIG2 symbol, not just its pixels ([383ef68](https://github.com/4thel00z/pdfboss/commit/383ef68fecb9df2c5512b4270f68ef70c2bceb64))
* **core:** make the Annex A list terminator reachable on every input ([91fbd2b](https://github.com/4thel00z/pdfboss/commit/91fbd2b65816e6e82222e916e83b3939746db959))
* **core:** reject JPXDecode instead of painting the codestream as pixels ([7a73864](https://github.com/4thel00z/pdfboss/commit/7a7386414f98003a455dd9439e5d9d40dbc59bd5))
* **core:** stop a zero-width bitmap from costing a pass per row to pack ([28bcfa4](https://github.com/4thel00z/pdfboss/commit/28bcfa4c4ebd48b1cf9a0e147d15a9afef4c2df7))
* **render:** report every drop, bound the report, and surface it to callers ([bf45bc2](https://github.com/4thel00z/pdfboss/commit/bf45bc25a10bccde8c9d71a916ba29cca8137700))


### Performance Improvements

* **core:** form JBIG2 contexts incrementally for nominal AT pixels ([3a7a5f8](https://github.com/4thel00z/pdfboss/commit/3a7a5f86f65b01a95b7c0de03f713ad4a0db703a))
* **core:** step over white bytes when materialising a buffered row ([bccfbbb](https://github.com/4thel00z/pdfboss/commit/bccfbbb5800b0b532caf473f62a59cd0789b0ad5))
* **render:** convert one-component samples through a lookup table ([bb74698](https://github.com/4thel00z/pdfboss/commit/bb74698a17c8b1474c9514281bd4529d2ad118e4))


### Documentation

* benchmark scanned-document rendering ([32dbf47](https://github.com/4thel00z/pdfboss/commit/32dbf47cf4c2bcb48abdc2a80e53451919633ae9))
* **core:** bound the wait for the MQ end-of-data signal ([637ab2a](https://github.com/4thel00z/pdfboss/commit/637ab2ac25101945f60299a7dd7e042ac36c8dc2))
* **core:** describe the row loop the fax decoder now runs ([754035f](https://github.com/4thel00z/pdfboss/commit/754035fbaf175663ceb35fd65c1310f368a4c478))
* **core:** place generic region decoding in the JBIG2 module layering ([623f880](https://github.com/4thel00z/pdfboss/commit/623f880baeddc44d4a233099064c6c50d9c3989b))
* **core:** say precisely which page information fields are read ([18326ce](https://github.com/4thel00z/pdfboss/commit/18326ce99c9bee94e6331829dbf081d005b953a6))
* **core:** say what the fax row decoder does not yet read ([64574ac](https://github.com/4thel00z/pdfboss/commit/64574acc60a7ea1566ae3543441666aa135faf2f))
* **core:** state the windowed context update's true read count ([10dfe80](https://github.com/4thel00z/pdfboss/commit/10dfe804ec55a4bbe6fc73fd6a2989e1dd87c93c))
* **core:** state which Table 11 entries the fax filter reads ([719f4e2](https://github.com/4thel00z/pdfboss/commit/719f4e2a8f398028817bd8d335b6bc937e5a1b93))
* state what JBIG2Decode covers and where it stops ([e99a3e3](https://github.com/4thel00z/pdfboss/commit/e99a3e37a33e2fa8ac7e0e6fe0fbd92972ae8620))

## [0.5.0](https://github.com/4thel00z/pdfboss/compare/v0.4.1...v0.5.0) (2026-07-25)


### Features

* **cli:** bundle substitute fonts by default ([0112ee6](https://github.com/4thel00z/pdfboss/commit/0112ee65d3a354ddd21edcfc9a6f0d33576f364d))

## [0.4.1](https://github.com/4thel00z/pdfboss/compare/v0.4.0...v0.4.1) (2026-07-25)


### Documentation

* list all library crates in the cargo add line ([b46a1ce](https://github.com/4thel00z/pdfboss/commit/b46a1ceb662d80d9424a003fc4abd550f3cb1a12))

## [0.4.0](https://github.com/4thel00z/pdfboss/compare/v0.3.0...v0.4.0) (2026-07-25)


### Features

* **aio:** AsyncDocument open flow with span-only xref chain walk ([7a9f9ae](https://github.com/4thel00z/pdfboss/commit/7a9f9ae9c32580579d04dab69d4111d565f3bd66))
* **aio:** chunked LRU CachedBackend with 64 KiB chunks and 32 MiB cap ([e76b590](https://github.com/4thel00z/pdfboss/commit/e76b59007bd250aeb0580653ed2fb68a9730f255))
* **aio:** decode_stream, read_span and metadata on AsyncDocument ([76d7d29](https://github.com/4thel00z/pdfboss/commit/76d7d29062f72f55847aeecfc62ddc51c196114f))
* **aio:** ElementStream logical layer with per-op content spans ([7f35cbe](https://github.com/4thel00z/pdfboss/commit/7f35cbee9e05fd960d2e66a622367d950edca6a7))
* **aio:** ElementStream physical layer with salvage semantics ([11f8a1d](https://github.com/4thel00z/pdfboss/commit/11f8a1d800d920a8b6efd95a150281b2542f0956))
* **aio:** fetch helper, tail scan and header version parse ([1f89196](https://github.com/4thel00z/pdfboss/commit/1f89196d7ae1a267a06b5b867b52ae5b7890d678))
* **aio:** FileBackend with positioned reads on the blocking pool ([aa56cdd](https://github.com/4thel00z/pdfboss/commit/aa56cdd0ffb36f2fa1962eb6b358eb98a7adb8ba))
* **aio:** HTTP range backend and open_url behind the http feature ([e70ccf4](https://github.com/4thel00z/pdfboss/commit/e70ccf4023d266b034c790472a4d4f3b538768ea))
* **aio:** new pdfboss-aio workspace crate with layered error type ([a0a26ad](https://github.com/4thel00z/pdfboss/commit/a0a26ad1f2f680a6cd8982e88cae10f774807734))
* **aio:** object-safe Backend trait and MemBackend ([8809e5a](https://github.com/4thel00z/pdfboss/commit/8809e5a529c78bf1528303a69b35dafac1545205))
* **aio:** page-tree index built at open with span-only fetches ([0e167b1](https://github.com/4thel00z/pdfboss/commit/0e167b1bf235be594992fb35aabc93971c5e9d24))
* **aio:** window parsers for classic and stream xref sections ([0e9e1f2](https://github.com/4thel00z/pdfboss/commit/0e9e1f2a89124f9982d6d9f5bb49ab4eb4f75351))
* **aio:** windowed get_object, resolve and object-stream cache ([722ba15](https://github.com/4thel00z/pdfboss/commit/722ba1524842364fc6f92d3af91bd71c0ec27edb))
* **cli:** add pdfboss hex with selectors and --annotate ([eaa21ca](https://github.com/4thel00z/pdfboss/commit/eaa21ca0a67a19c84a6a3e60ad98519626aaf2b2))
* **cli:** add pdfboss json value-tree dump ([0eba71b](https://github.com/4thel00z/pdfboss/commit/0eba71b435acc6c5e0b3042c66495b24b48ba264))
* **cli:** add pdfboss q with -r and --hex span dumps ([f15dbe0](https://github.com/4thel00z/pdfboss/commit/f15dbe0ec0e65b35f2d3e4280c66c745f09cff59))
* **cli:** compile and run jq programs via the jaq engine ([0b50218](https://github.com/4thel00z/pdfboss/commit/0b50218c8580a1d8226304ade1168ed514a5f9ba))
* **cli:** convert documents to the fq-style JSON value tree ([785c76c](https://github.com/4thel00z/pdfboss/commit/785c76ce89c5c80071275e4d18b45b80921f259d))
* **cli:** hexyl-style hexdump engine ([3c6596d](https://github.com/4thel00z/pdfboss/commit/3c6596d225f22537f728a6ee9e135cfbaec42496))
* **cli:** input abstraction and exit-code plumbing for explorer subcommands ([8e6cdee](https://github.com/4thel00z/pdfboss/commit/8e6cdee5160150fad32871f31d58b93d7b20cdef))
* **cli:** pdfboss tui subcommand over file or http targets ([f4debbd](https://github.com/4thel00z/pdfboss/commit/f4debbd09fab6d59c791d5ca34568e776d530e92))
* **core:** content-operator elements with in-content spans ([aa0e37a](https://github.com/4thel00z/pdfboss/commit/aa0e37a2634d36ca5921514b30296c18fc6d9b31))
* **core:** document byte/xref accessors, spanned parses, page object refs ([15b13d3](https://github.com/4thel00z/pdfboss/commit/15b13d37621b342eb00d2fe51880b268f8ae74d3))
* **core:** element model types (Span, Element, ElementOpts, XrefKind) ([074a799](https://github.com/4thel00z/pdfboss/commit/074a7993cf710af0f043de4767341556154e0a97))
* **core:** lazy physical element iteration with byte spans ([4bfc6e2](https://github.com/4thel00z/pdfboss/commit/4bfc6e23035199fe76ab8f2cef76bf62a939ed63))
* **core:** logical element iteration (pages, fonts, images, annotations) ([5636d21](https://github.com/4thel00z/pdfboss/commit/5636d21f43f0bb92f48db1237504dd6f74bb285c))
* **core:** public xref iteration and span-reporting section parser ([fcf613f](https://github.com/4thel00z/pdfboss/commit/fcf613f84c55d1e21096c33936ca80eb1157fcec))
* **core:** span-reporting content-stream parser ([4917a2a](https://github.com/4thel00z/pdfboss/commit/4917a2a477f65b82bebc788c08530aa96fedc531))
* distribute the Rust crates on crates.io ([76ed3f0](https://github.com/4thel00z/pdfboss/commit/76ed3f0080c3914f5f6632cda864e2a671abafe9))
* **python:** async element streaming via AsyncDocument.elements() ([49d0ca6](https://github.com/4thel00z/pdfboss/commit/49d0ca67ef682e34cd1c98117b014bfcd3df54e4))
* **python:** AsyncDocument with open/from_bytes/metadata/get_object ([b220198](https://github.com/4thel00z/pdfboss/commit/b220198159d7f18122919d2799168b4dccf9d3de))
* **python:** AsyncDocument.open_url over HTTP range requests ([1753277](https://github.com/4thel00z/pdfboss/commit/1753277962506ffff08b07d0e4685aedc20f5a70))
* **python:** Element.value() lazy object-to-Python conversion ([0ce7509](https://github.com/4thel00z/pdfboss/commit/0ce7509cb80dc933300fed133adbd0459059ff14))
* **python:** sync Document.elements() iterator with Element kind/span/ref/page ([489f9c8](https://github.com/4thel00z/pdfboss/commit/489f9c809f2bb72b467025f690c9d3d1abca5f25))
* **python:** type stubs for Element, elements() and AsyncDocument ([7b66fb7](https://github.com/4thel00z/pdfboss/commit/7b66fb713beeb149687b77b04cd989bf2d9a69a0))
* **tui:** app state machine with msg/cmd update loop ([9bcad29](https://github.com/4thel00z/pdfboss/commit/9bcad2945e4b85b55d8ba4aab10b65c1a5a88f2b))
* **tui:** frame rendering with TestBackend snapshots ([1f9eb99](https://github.com/4thel00z/pdfboss/commit/1f9eb9999738a50f74b476d2d98ac2e980442553))
* **tui:** half-block page preview model with debounce and spinner ([ec7d283](https://github.com/4thel00z/pdfboss/commit/ec7d283f5d1e04ee612d001adc0bd3961526da0e))
* **tui:** hexyl-style hex pane model with windowed spans ([df1541b](https://github.com/4thel00z/pdfboss/commit/df1541b37501cbfb3b8d3ead9b73cac714650eb4))
* **tui:** incremental search model with generation-tagged hits ([0e7d9e7](https://github.com/4thel00z/pdfboss/commit/0e7d9e785d4a4dc0424410680121124b0101e9c5))
* **tui:** inspector with pretty/raw/decoded/ops views and ref cursor ([eb64423](https://github.com/4thel00z/pdfboss/commit/eb64423a60d4ebe9f70e8bf6c9808aca2f3e1da3))
* **tui:** key-to-action mapping ([427e507](https://github.com/4thel00z/pdfboss/commit/427e507b90ba84c5edca9d17de4079a3b3f115be))
* **tui:** lazy element tree state machine ([5fce7a6](https://github.com/4thel00z/pdfboss/commit/5fce7a6c602457451a80f448ac037ce7b916b06b))
* **tui:** scaffold pdfboss-tui workspace crate ([9b1e1fa](https://github.com/4thel00z/pdfboss/commit/9b1e1faf015b1e73bcc93ddda7f4659f324a8299))
* **tui:** tokio event loop with background command executor ([4f79d5a](https://github.com/4thel00z/pdfboss/commit/4f79d5a55a8567eab910b9d9fb1297458f00e7c8))


### Bug Fixes

* **aio:** emit classic section before its hybrid stream for core parity ([2fbccad](https://github.com/4thel00z/pdfboss/commit/2fbccad8577673f8b1359eb63aadd592db285ebd))
* **aio:** keep cache byte accounting exact when a chunk is re-inserted ([3332536](https://github.com/4thel00z/pdfboss/commit/3332536cf1959a0e004b01a4ea5bf2c0a2018817))
* **aio:** phase-review fixes — encrypted-doc rejection, salvage parity, owned stream, body cap ([c789f2d](https://github.com/4thel00z/pdfboss/commit/c789f2d59146ebc1b7b049c9fbaa38d293d18741))
* **aio:** re-export FileBackend from the crate root ([2a421a9](https://github.com/4thel00z/pdfboss/commit/2a421a9deedeb2cec23385f19511e0a48ac5d61c))
* **aio:** reuse core content spans and resolve resource categories ([f074129](https://github.com/4thel00z/pdfboss/commit/f07412955f82a1ad645f4e7093486915bebc8eec))
* **aio:** signal window growth for truncated stream sections ([5be941d](https://github.com/4thel00z/pdfboss/commit/5be941d2d33dd8e0b33cc212c5280c28f96cf258))
* **cli:** bound fabricated --hex spans against the file length ([07ab339](https://github.com/4thel00z/pdfboss/commit/07ab339654f2d712d1c0cc975a3b2504a02cf6c3))
* **cli:** tui accepts URLs unconditionally like the other subcommands ([d2fc113](https://github.com/4thel00z/pdfboss/commit/d2fc1137887dceeae7c148921b4785c5848142d0))
* **core:** surface hybrid /XRefStm sections in element iteration ([5fdf1cc](https://github.com/4thel00z/pdfboss/commit/5fdf1ccb26036b2a73e3c9ffa92dfcad3585a8b4))
* pre-merge polish — docs refresh, error-message normalization, tui target context, aio window ceiling ([e9c5cc8](https://github.com/4thel00z/pdfboss/commit/e9c5cc87ab04d0ac4a0b99fbbda0c53fa0ce1900))
* **tui:** construct the terminal guard before EnterAlternateScreen ([62a67ad](https://github.com/4thel00z/pdfboss/commit/62a67ad03678e47d2b5c1c6e98ed660d829c4db2))
* **tui:** correct straddling-window fetch and align byte classes with the CLI ([1c03105](https://github.com/4thel00z/pdfboss/commit/1c031056027b70112b46122e43db2d94dd6e879c))
* **tui:** idempotent batch delivery and failed-section retry ([cd0c981](https://github.com/4thel00z/pdfboss/commit/cd0c98185a9a9bb3193790f1296c438e38d4944d))
* **tui:** phase-review fixes — search-cancel epoch, preview byte cache, trailer dead-end, tree failure signal ([a6d3aa8](https://github.com/4thel00z/pdfboss/commit/a6d3aa880d7c3db7a4a9416841a3b3c38999d15c))
* **tui:** resolve broken intra-doc links for cargo doc -D warnings ([5fdb6b4](https://github.com/4thel00z/pdfboss/commit/5fdb6b4a0d2eb1c3467b106262f6a6725d4c2e1b))


### Documentation

* **cli:** update hexdump module doc now that hex is wired ([c52f275](https://github.com/4thel00z/pdfboss/commit/c52f2750fddb1ac653a2f48d236c97431e6c4453))
* **core:** document element iteration ([3ed5d45](https://github.com/4thel00z/pdfboss/commit/3ed5d45086d25fe7e4da457c1f200396e02dec95))
* **core:** pin element ordering contract; guard testkit fixture casts ([e4e8378](https://github.com/4thel00z/pdfboss/commit/e4e8378dde54833e7ebc9f6dac44b3354f58245f))
* design spec for element iterator, async IO, TUI explorer, fq-style CLI ([b8ffd08](https://github.com/4thel00z/pdfboss/commit/b8ffd08c464497f1070e65a167dc192424428efb))
* **plans:** element-explorer plan 01 — core element model ([c44a8da](https://github.com/4thel00z/pdfboss/commit/c44a8dad0b65d495f4c0cd0830491f6ff8a90307))
* **plans:** element-explorer plans 02-05 — aio, python, cli, tui ([0666d73](https://github.com/4thel00z/pdfboss/commit/0666d7322b7d2334721fefb0682cd5f1579138bd))
* reword README element-iteration feature item to list style ([108ace0](https://github.com/4thel00z/pdfboss/commit/108ace0555fa9b7935f1401c9b541283de58185e))

## [0.2.1](https://github.com/4thel00z/pdfboss/compare/v0.2.0...v0.2.1) (2026-07-16)


### Performance Improvements

* **core:** add an FxHash-based FastMap; use for Dict, caches, and xref ([e8adb40](https://github.com/4thel00z/pdfboss/commit/e8adb40ab55a8f123cfd5cbf4a28381b23c48aaa))
* **render:** cache flattened glyph outlines, not just parsed ones ([7a2654e](https://github.com/4thel00z/pdfboss/commit/7a2654e82fdc7b99bb86b17af1be9ce5f5e4253d))
* **render:** drop per-curve alloc and finish-clone in the path flattener ([16950ce](https://github.com/4thel00z/pdfboss/commit/16950ce8008112c567401f6499b85728af5ca879))
* **render:** memoize glyph outlines per gid ([7c13df6](https://github.com/4thel00z/pdfboss/commit/7c13df6fdfe77f937816a3984cefc5feb04ab599))
* **render:** route glyph and font-load maps through the fast hasher ([a9ead58](https://github.com/4thel00z/pdfboss/commit/a9ead58b101db1ba56b5f61c0a2b892da5a0b97f))

## [0.2.0](https://github.com/4thel00z/pdfboss/compare/v0.1.0...v0.2.0) (2026-07-15)


### Features

* **cli:** add --fonts tier flag to render command ([a4034ea](https://github.com/4thel00z/pdfboss/commit/a4034ea9936e7bf9908038b939e04f8bedb5d3b2))
* **content:** parse Type3 d0/d1 glyph-metric operators ([2c2d194](https://github.com/4thel00z/pdfboss/commit/2c2d19457388675e9f524da146087db03c1dc8a2))
* **encoding:** standard-14 AFM advance width tables ([6d5775d](https://github.com/4thel00z/pdfboss/commit/6d5775d5489ece4289d6eba05cb6fe93d9169d3a))
* **py:** add fonts= tier parameter to Page.render ([6a1319c](https://github.com/4thel00z/pdfboss/commit/6a1319c386c7bf8ff6f56601bb56e4a04b8905ae))
* **python:** discover pdfboss-fonts for fonts=full; font_dir override ([be518f3](https://github.com/4thel00z/pdfboss/commit/be518f3b7fc17a257a9b2c018403e9b692a1f005))
* **python:** pdfboss-fonts data package with the OFL substitute faces ([d2d02be](https://github.com/4thel00z/pdfboss/commit/d2d02beb8bda0bd8666b6b881cd9b815dac5dae5))
* **python:** pdfboss[full] extra + pdfboss-fonts release pipeline ([b60f704](https://github.com/4thel00z/pdfboss/commit/b60f704c30305267b64e52841cb4e05b7f8cb732))
* **render:** add GlyphPainting tier and RenderOptions gate ([eef8b17](https://github.com/4thel00z/pdfboss/commit/eef8b17d929c921bb67d6d13e7a949490cab580f))
* **render:** advance glyphs by the PDF /Widths, program advance as fallback ([9711bfd](https://github.com/4thel00z/pdfboss/commit/9711bfd904dbeb2902393bdcb5f91b0ec619a7dc))
* **render:** bundle OFL substitute faces behind the substitute-fonts feature ([0518969](https://github.com/4thel00z/pdfboss/commit/0518969b0360c798c14686ee063051088382b868))
* **render:** decrypt and segment Type1 FontFile programs ([c176f34](https://github.com/4thel00z/pdfboss/commit/c176f3428a62090f0bf68f717828922e91d5e99e))
* **render:** honor built-in StandardEncoding for embedded Type1 fonts ([23473d3](https://github.com/4thel00z/pdfboss/commit/23473d3d14ac6a7cdb73fc7149e42c00a7b544e4))
* **render:** honor Type3 d0/d1 colored vs uncolored glyphs ([bb98088](https://github.com/4thel00z/pdfboss/commit/bb9808824419268d8c769d18f1918613841b58c9))
* **render:** interpret CFF Type2 charstrings into outlines ([7aa88e4](https://github.com/4thel00z/pdfboss/commit/7aa88e4ea72145a6a43609c81ddd501f699df522))
* **render:** interpret Type1 charstrings into outlines ([dbae39c](https://github.com/4thel00z/pdfboss/commit/dbae39c814c0f071e271e7d715f2892294dd5b71))
* **render:** map simple TrueType glyphs via /Encoding and /Differences ([e626893](https://github.com/4thel00z/pdfboss/commit/e62689395c5b523421d8b5c88ad40d947d99d1f2))
* **render:** paint embedded CFF fonts, gated by the AllEmbedded tier ([f1410a2](https://github.com/4thel00z/pdfboss/commit/f1410a273c9d69b807ab9a2c488955a869005928))
* **render:** paint embedded Type1 fonts, gated by the AllEmbedded tier ([601744d](https://github.com/4thel00z/pdfboss/commit/601744d56212be7fb5618c2d0e4290f1bfac9e12))
* **render:** paint Type3 glyphs by re-entering the executor, gated ([7849b1c](https://github.com/4thel00z/pdfboss/commit/7849b1c80496d1be74861f059c6dca392b7fc0f5))
* **render:** parse the CFF container (INDEX/DICT/charset) ([9c1b047](https://github.com/4thel00z/pdfboss/commit/9c1b0472c0ee9d1a2159499c34810c9f1c2bb95d))
* **render:** parse the post table for glyph-name lookup ([dcf77d7](https://github.com/4thel00z/pdfboss/commit/dcf77d7997b5ac5a24be50bb877e1167cca0715c))
* **render:** parse Type1 FontMatrix, Encoding, Subrs, CharStrings ([59f1833](https://github.com/4thel00z/pdfboss/commit/59f18339c02cedab2a25ee0fcf0e51065c584504))
* **render:** parse Type3 font dicts (CharProcs, FontMatrix, widths) ([bb22596](https://github.com/4thel00z/pdfboss/commit/bb22596250b7b870d3abf9a4c8a66a19e9b254ad))
* **render:** substitute non-embedded fonts at Full, AFM-14 advances ([4b03a79](https://github.com/4thel00z/pdfboss/commit/4b03a79c62d1e638e529ee5ab32af8de4a6f8b26))
* **render:** substitute-source option, provider trait, face request ([65d4a1d](https://github.com/4thel00z/pdfboss/commit/65d4a1def2addd1eac9cc1bc17d078a48fd5948d))


### Bug Fixes

* **encoding:** reject non-Core-14 siblings in standard-14 width lookup ([e8e8056](https://github.com/4thel00z/pdfboss/commit/e8e8056b97840dc1db32f1480b91e892e09cb02f))
* **render:** bound callothersubr passthrough; flex open-guard; 255 test ([117f27e](https://github.com/4thel00z/pdfboss/commit/117f27e8042bfe5e1fa11fc641d70f2df5b0807d))
* **render:** cap aggregate CID /W expansion; correct tier-test comment ([46bfe3b](https://github.com/4thel00z/pdfboss/commit/46bfe3b4c9ea4ab34bc3a55d47cd764652d1767d))
* **render:** consume a single eexec separator; leniency tests ([31334e4](https://github.com/4thel00z/pdfboss/commit/31334e4c80ea8278522946252251c15b7d8b0501))
* **render:** paint bare-encoding standard-14; correct NOTICE; Symbol prefix; CLI feature ([53e09af](https://github.com/4thel00z/pdfboss/commit/53e09af67daeac0da48c77bb8e4a63c387f6b571))
* **render:** saturate /Differences code increment and document load_simple tiers ([f4aa144](https://github.com/4thel00z/pdfboss/commit/f4aa1441cebe00ebf6f08574b906e3fb3dcb2530))
* **render:** scope substitution to simple fonts; preserve Type3/Type0 ([985368c](https://github.com/4thel00z/pdfboss/commit/985368ccdc0e4edfa961200de35ad4fcd3bfb34a))


### Documentation

* **render:** design spec for full glyph painting ([6fb3476](https://github.com/4thel00z/pdfboss/commit/6fb34762b5e79c5e988820d1613379ec8a72ea95))

## 0.1.0 (2026-07-14)


### Features

* **core:** decrypt AES (AESV2 and AESV3) Standard-handler files ([c8529ee](https://github.com/4thel00z/pdfboss/commit/c8529ee614339a7dff0f704058f4970a7aefc3a4))
* **core:** decrypt Standard-handler RC4 files (empty user password) ([253be12](https://github.com/4thel00z/pdfboss/commit/253be124a6c3735fc5854b0527e715304abb8bd8))
* initial pdfboss release — clean-room PDF toolkit in Rust ([42a46db](https://github.com/4thel00z/pdfboss/commit/42a46db0468ba9682067b13e1e39fb97ac129c7a))
* **render:** paint embedded TrueType glyph outlines ([161aaad](https://github.com/4thel00z/pdfboss/commit/161aaad54c0e0ab29752a4d152178ec6262adaa3))
* **render:** TrueType glyf outline parser ([ec2f9b0](https://github.com/4thel00z/pdfboss/commit/ec2f9b0a48dc176a974fee8362a19a30161b98a9))


### Performance Improvements

* **core:** allocation-free lexing of well-formed numbers and names ([675fa81](https://github.com/4thel00z/pdfboss/commit/675fa811c95109723ec9027b36a11c596fc09d0e))
* **core:** apply the TIFF predictor in place on owned data ([a589a2d](https://github.com/4thel00z/pdfboss/commit/a589a2dfdd04904808ebc076433417030a760257))
* **core:** cache decoded object streams and parse their header once ([1cfdabd](https://github.com/4thel00z/pdfboss/commit/1cfdabdefdb7e929b450a9407a39d098113a22bb))
* **core:** lazy page-tree loading with cheap page_count ([99e8f4e](https://github.com/4thel00z/pdfboss/commit/99e8f4ec6c81a819b699657d184a314ac197c248))
* **core:** use the zlib-rs FlateDecode backend ([14b03df](https://github.com/4thel00z/pdfboss/commit/14b03dfc01dbdfbafd5111755d04f2d2497fec00))
* enable thin LTO and codegen-units=1 for release builds ([30b8f69](https://github.com/4thel00z/pdfboss/commit/30b8f6931f2298cd00232d44f74280f063fd2b69))
* **render:** active-edge table + row-extent-bounded fill ([ab89290](https://github.com/4thel00z/pdfboss/commit/ab89290ef3ea2f6fb7c0036ef8b4594d5b839485))
* **render:** share clip mask behind Rc (clone-on-write) ([d99f5d1](https://github.com/4thel00z/pdfboss/commit/d99f5d14981a5ab234af15fb6479f82b12945966))
* **text:** decode glyphs without a per-glyph String allocation ([cfc4bcc](https://github.com/4thel00z/pdfboss/commit/cfc4bcce7ffd4d5d27c605f437ad98ab9d4051b7))


### Documentation

* note AES encryption support in the performance spec ([c3a98a6](https://github.com/4thel00z/pdfboss/commit/c3a98a6e2ed2f5bde5f4f6026c07df019597a727))
* note embedded-TrueType glyph painting support ([2c19230](https://github.com/4thel00z/pdfboss/commit/2c19230f1aff5f2ce61762ca8d961c20c3938825))
* note RC4 encryption support in the performance spec ([19bb5d3](https://github.com/4thel00z/pdfboss/commit/19bb5d3a310c318d4af52028784a2b5dbea0e0f8))
* record performance results and deferred work in the spec ([4d4e1ee](https://github.com/4thel00z/pdfboss/commit/4d4e1ee94afb760fcdd033b6d94544381dfb3704))
