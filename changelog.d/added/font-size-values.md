`font-size` accepts percentages, the keywords `xx-small` to `xxx-large`, `smaller`, `larger`
and `calc()`. Until now, such a declaration was ignored. In a page with
`html { font-size: 62.5% }`, every length in `rem` was 1.6 times too large as a result.
