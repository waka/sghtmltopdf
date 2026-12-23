Header or footer HTML that does not fit in the margin is now cut at its edge, as documented (#227).
A block that crossed the edge could be left out whole, as if it went to a second page: with a margin
of 100px, the second of two blocks of 60px was missing.
