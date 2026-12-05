A top margin that meets an unforced page break is truncated, as CSS Fragmentation 3
section 5.2 says and Chrome does, so a block that did not fit at the bottom of a page starts
at the very top of the next one instead of its margin below it. A margin after a forced
break (`break-before`/`break-after: always`) and at the top of the first page is kept. A
container whose own top margin, border and padding do not fit in what is left of the page
starts on the next page rather than leaving its top border behind.
