# Conformance, vendored

`authoring.json` is a copy of the Open World Format's
`conformance/authoring/cases.json` (the authoring outcome suite), kept here
so CI runs it with no sibling checkout; `tests/authoring_outcomes.rs` runs
every case through the live authority (`LiveWorld::submit`). It is the suite
released with the format's 0.5.3, the version this workspace depends on.
Refresh it from the spec repository when the suite changes; it is not edited
here.

`h3.json` and `outcomes/h3.json` are copies of the format's scene and
outcomes for its map cells extension (`ext-h3`, version 0.1, proposed), from
the 0.6.1 this workspace depends on; `tests/cells.rs` runs them with cell
centres from an H3 library.
