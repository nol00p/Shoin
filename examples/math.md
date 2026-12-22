# Math

Inline formulas sit between single dollar signs: $x^2 + y^2 = r^2$,
$\alpha \rightarrow \beta$ and $\frac{a+b}{c}$. Common LaTeX commands
become Unicode symbols.

A display formula on one line goes between double dollar signs:

$$E = mc^2$$

$$\sum_{i=1}^{n} i = \frac{n(n+1)}{2}$$

A block can span several lines between `$$` lines. Here is a
fraction laid out over several rows:

$$
\frac{a + b}{c - d} = \frac{1}{2}
$$

A sum with its limits:

$$
\sum_{k=0}^{\infty} \frac{x^k}{k!} = e^x
$$

The quadratic formula has a square root in the numerator.

$$
x = \frac{-b \pm \sqrt{b^2-4ac}}{2a}
$$

Letter scripts can use Unicode.

$$
e^x \quad x^{ab} \quad e^{\alpha t} \quad A^T \quad x_\beta
$$

Inline formulas can use the same scripts, as in $e^x$ and $x_\beta$.

A matrix:

$$
A = \begin{pmatrix} a & b \\ c & d \end{pmatrix}
$$

Cases:

$$
|x| = \begin{cases} x & x \ge 0 \\ -x & x < 0 \end{cases}
$$

Aligned equations:

$$
\begin{aligned}
(a + b)^2 &= a^2 + 2ab + b^2 \\
(a - b)^2 &= a^2 - 2ab + b^2
\end{aligned}
$$

Try `j` and `k` on the matrix. The cursor moves over it row by row.
Press `i` to see the whole block of TeX, then `Esc` to draw it again.
On an inline formula, `i` shows the TeX on just that line.

`math = false` under `[markdown]` in `input.conf` keeps the TeX as
written.
