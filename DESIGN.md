# Gallery design

## Layout

Keep Library, Saved, Downloads, and Sources in that order.
Use the bottom bar on phones. At 600 dp wide and 340 dp high, move that same
navigation into a rail. The library header shows the current source and puts
search beside the filters.

Give the viewer the full screen, keep Back available, and restore the grid
position on return. A view should keep its own search and scroll state where
the source's retention rules allow it.

## Styling

The color roles are in
[`colors.xml`](app/src/main/res/values/colors.xml). The main surface is
`#141715`, raised surfaces are `#1D221E`, the green accent is `#BDC9A4`, and
main text is `#E8ECE5`. The selected destination uses `#303A29` and reports
its selected state to the screen reader.

Use Android's sans-serif type. Keep toolbar titles at 24 sp and directory
rows at 16 sp for the label and 13 sp for the supporting text. Use 48 dp
touch targets and let navigation labels wrap to two lines.

## Controls

The source picker opens from the library header. Keep chat folders in the
chat browser and saved tags in web search. Use the same row layout in
Settings, Sources, and Saved so an action is easy to spot.

An empty library should lead somewhere useful. Offer import for local files,
filters for an empty search, or source setup when a connection needs work.
Keep labels available for actions that also have swipe or tap gestures.
