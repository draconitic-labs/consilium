"""Offline real-variable checks for a single explicit function and its differential equation.
Input is data only. Build expressions from known constructors, never a general expression evaluator.
"""
import json
import re
import sys

if __name__ == "__main__":
    import resource
    resource.setrlimit(resource.RLIMIT_CPU, (4, 4))
    if sys.platform == "linux":  # macOS refuses this limit
        resource.setrlimit(resource.RLIMIT_AS, (512 << 20, 512 << 20))
    sys.path.insert(0, sys.argv[1])

import sympy as s

X = s.Symbol("x", real=True)
Y = s.symbols("Y D DD", real=True)
FUNCTIONS = {"sin": s.sin, "cos": s.cos, "exp": s.exp}
TOKENS = re.compile(r"\\?[a-zA-Z]+|\d+(?:\.\d+)?|[+\-*/^(){}[\]]")
PAIRS = {"(": ")", "[": "]", "{": "}"}


class Unsupported(Exception):
    pass


class Expression:
    """A small grammar with implicit multiplication and braced TeX arguments."""

    def __init__(self, source, names):
        self.names = names
        self.negative_base = False
        self.tokens = []
        source = source.replace("**", "^")
        pos = 0
        for token in TOKENS.finditer(source):
            if source[pos:token.start()].strip() or len(self.tokens) >= 128:
                raise Unsupported
            value = token.group().lstrip("\\")
            if value.isalpha() and value not in names and value not in FUNCTIONS and value not in ("frac", "sqrt"):
                if token.group().startswith("\\") or not all(c in names for c in value):
                    raise Unsupported
                self.tokens.extend(value)
            else:
                self.tokens.append(value)
            pos = token.end()
        if source[pos:].strip() or len(self.tokens) > 128:
            raise Unsupported
        self.tokens.reverse()

    def atom(self):
        if not self.tokens:
            raise Unsupported
        token = self.tokens.pop()
        if token in PAIRS:
            value = self.read()
            if not self.tokens or self.tokens.pop() != PAIRS[token]:
                raise Unsupported
            return value
        if token in self.names:
            return self.names[token]
        if token[0].isdigit() and len(token) <= 8:
            return s.Rational(token)
        if token == "frac":
            return self.divide(self.atom(), self.atom())
        if token == "sqrt":
            arg = self.atom()
            if arg.free_symbols or arg.is_nonnegative is not True:
                raise Unsupported
            return s.sqrt(arg)
        if token in FUNCTIONS:
            grouped = self.tokens and self.tokens[-1] in PAIRS
            arg = self.atom()
            if not grouped and self.tokens and self.tokens[-1] not in (")", "}", "]", "+", "-", "*", "/"):
                raise Unsupported
            return FUNCTIONS[token](arg)
        raise Unsupported

    @staticmethod
    def divide(a, b):
        # Do not cancel holes in the domain.
        if b.free_symbols or b.is_zero is not False:
            raise Unsupported
        return a / b

    def read(self, minimum=0):
        if self.tokens and self.tokens[-1] in ("+", "-"):
            sign = self.tokens.pop()
            value = self.read(3)
            if sign == "-":
                value = -value
        else:
            value = self.atom()
        while self.tokens and self.tokens[-1] not in PAIRS.values():
            op = self.tokens[-1]
            level = {"+": 1, "-": 1, "^": 3}.get(op, 2)
            if level < minimum:
                break
            if op in ("+", "-", "*", "/", "^"):
                self.tokens.pop()
            if op == "^":
                power = self.atom()
                if self.tokens and self.tokens[-1] == "^":
                    raise Unsupported
                if power.free_symbols:
                    if value.is_negative and power == X:
                        self.negative_base = True
                    elif value.free_symbols or value.is_positive is not True:
                        raise Unsupported
                elif power.is_Integer:
                    if not 0 <= power <= 12:
                        raise Unsupported
                elif value != s.E or power.is_real is not True:
                    raise Unsupported
                value = value ** power
                if any(abs(int(n)).bit_length() > 512 for n in value.atoms(s.Integer)):
                    raise Unsupported
                continue
            other = self.read(level + 1)
            if op == "+":
                value += other
            elif op == "-":
                value -= other
            elif op == "/":
                value = self.divide(value, other)
            else:
                value *= other
        return value

    def parse(self, allow_negative=False):
        result = self.read()
        if self.tokens or (self.negative_base and not allow_negative):
            raise Unsupported
        if result.has(s.zoo, s.nan, s.oo) or s.count_ops(result) > 100:
            raise Unsupported
        return result


# Expressions may span lines. Ignore examples in code and do not interpret prose as algebra.
MATH = re.compile(r"\\\[(.*?)\\\]|\\\((.*?)\\\)|\$\$(.*?)\$\$|\$([^$\n]+)\$", re.S)


def clauses(text, strict=False):
    text = re.sub(r"(?ms)^[ \t]*(`{3,}|~{3,}).*?(?:^[ \t]*\1[ \t]*$|\Z)", "", text)
    text = re.sub(r"`[^`]*`", "", text)
    chunks = MATH.split(text)
    for i, chunk in enumerate(chunks):
        if not chunk or "=" not in chunk:
            continue
        plain = i % 5 == 0
        if plain:
            chunk = re.sub(r"(?i)\b(?:solve|given|with|solution is|and|where)\b[: ]*", "\n", chunk)
        chunk = (chunk.replace("−", "-").replace("′", "'").replace("″", "''")
                 .replace(r"\left", "").replace(r"\right", "").replace(r"\cdot", "*")
                 .replace(r"\times", "*").replace(r"\dfrac", r"\frac")
                 .replace(r"\,", " ").replace(r"\!", "").replace(r"\prime", "'")
                 .replace("φ", r"\phi ").replace("ψ", r"\psi "))
        chunk = re.sub(r"\\frac\{d\^2y\}\{d([xt])\^2\}", r"y''(\1)", chunk)
        chunk = re.sub(r"\\frac\{dy\}\{d([xt])\}", r"y'(\1)", chunk)
        chunk = re.sub(r"\{('{1,2})\}", r"\1", chunk)
        chunk = chunk.replace(r"\ ", " ")
        for part in re.split(r"[,;]|\\q?quad\b|\\\\" + (r"|\n" if plain else ""), chunk):
            part = part.strip().rstrip(".")
            boxed = part.startswith(r"\boxed{") and part.endswith("}")
            if boxed:
                part = part[7:-1].strip()
            if len(part) > 512 or part.count("=") > 1:
                if strict and re.search(r"\b[yf](?:'|\()", part):
                    raise Unsupported
                continue
            if "=" in part:
                left, right = part.split("=")
                yield re.sub(r"\s+", "", left), right.strip(), boxed


def counterexample(expr):
    reduced = s.simplify(expr)
    if reduced == 0:
        return None
    # Samples may disprove an identity. They can never certify one.
    for point in (0, 1, -1, 2):
        value = s.simplify(reduced.subs(X, point))
        if value.is_finite and value.is_zero is False:
            return point, str(value)[:96]
    raise Unsupported


def problem(question, answer):
    query = list(clauses(question, strict=True))
    reply = list(clauses(answer))
    if len(query) + len(reply) > 160 or re.search(r"(?i)\bcomplex\b", question):
        raise Unsupported
    names = {"e": s.E, "pi": s.pi}
    for lhs, rhs, _ in query + reply:
        name = lhs.lstrip("\\")
        if name in ("varphi", "phi", "psi"):
            value = Expression(rhs, names).parse()
            if name in names and names[name] != value:
                raise Unsupported
            names[name] = value

    def functions(rows):
        return [row for row in rows if re.fullmatch(r"[yf]\([xt]\)", row[0])]

    candidates = functions(reply)
    if not candidates:
        # Bare y = ... needs an unambiguous independent variable.
        for left, right, boxed in reply:
            if left == "y" and "y" not in right:
                symbols = set(re.findall(r"[A-Za-z]+", right)) & {"x", "t"}
                if len(symbols) == 1:
                    candidates.append((f"y({symbols.pop()})", right, boxed))
    if not candidates and any(re.fullmatch(r"[fy]'{1,2}\([xt]\)", left) for left, _, _ in reply):
        candidates = functions(query)
    if not candidates or len({c[0] for c in candidates}) != 1:
        raise Unsupported
    lhs, rhs, _ = next((c for c in reversed(candidates) if c[2]), candidates[-1])
    fn, var = lhs[0], lhs[2]
    names[var] = X
    variables = re.compile(r"(?<![A-Za-z\\])" + fn + r"('{0,2})(?:\(" + var + r"\))?(?![A-Za-z'(])")
    equation = None
    conditions = {}
    derivative = None
    for group in (query, reply):
        for left, right, _ in group:
            label = re.fullmatch(fn + r"('{0,2})\((-?\d{1,4})\)", left)
            if label:
                key = (len(label[1]), int(label[2]))
                if key not in conditions or group is query:
                    value = Expression(right, names).parse()
                    if value.free_symbols or (key in conditions and value != conditions[key]):
                        raise Unsupported
                    conditions[key] = value
                continue
            if group is query and re.fullmatch(fn + r"'{0,2}\(.*\)", left) and not left.endswith(f"({var})"):
                raise Unsupported
            row = left + "-(" + right + ")"
            if fn + "'" not in row:
                if group is query and re.search(r"[fy]'", row):
                    raise Unsupported
                continue
            # Reserve placeholders for the function and its first two derivatives.
            if re.search("[YD]", row):
                raise Unsupported
            row = variables.sub(lambda m: " " + ("Y", "D", "DD")[len(m[1])] + " ", row)
            direct = re.fullmatch(fn + r"'{1,2}(?:\(" + var + r"\))?", left)
            if group is reply and direct and not variables.search(right):
                derivative = (left.count("'"), right)
                continue
            residual = Expression(row, dict(names, Y=Y[0], D=Y[1], DD=Y[2])).parse()
            if not residual.has(*Y[1:]):
                raise Unsupported
            if equation is not None and residual not in (equation, -equation):
                raise Unsupported
            equation = residual
        if equation is not None:
            break

    if equation is not None:
        derivative = None
    else:
        if derivative is None:
            raise Unsupported
        order, expression = derivative
        equation = Y[order] - Expression(expression, names).parse()
        # A new function must not pass in place of the one to differentiate.
        for given, source, _ in functions(query):
            if given != lhs or counterexample(Expression(source, names).parse() - Expression(rhs, names).parse()):
                raise Unsupported
    return lhs, Expression(rhs, names), equation, conditions, derivative


def check(question, answer, original=None):
    lhs, expression, equation, conditions, derivative = problem(question, answer)
    fn, var = lhs[0], lhs[2]
    solution = expression.parse(allow_negative=True)
    if original is not None:
        old_lhs, old_expr, old_eq, old_conditions, old_deriv = problem(question, original)
        # Keep enough conditions to specify the example. Further evaluations
        # in worked answers (e.g. additional sequence terms) may be omitted.
        order = 2 if old_eq.has(Y[2]) else 1
        if old_lhs != lhs or len(conditions) < min(order, len(old_conditions)):
            raise Unsupported
        if old_deriv:
            if not derivative or derivative[0] != old_deriv[0] or counterexample(old_expr.parse() - solution):
                raise Unsupported
        elif equation not in (old_eq, -old_eq):
            raise Unsupported
    if expression.negative_base:
        half = s.simplify(solution.subs(X, s.S.Half))
        if half.is_real is False and half.is_finite:
            return "Mismatch", f"{lhs} raises a negative base to {var} and is nonreal at {var} = 1/2."
        raise Unsupported
    values = [solution, s.diff(solution, X), s.diff(solution, X, 2)]
    failure = counterexample(equation.xreplace(dict(zip(Y, values))))
    if failure:
        point, value = failure
        return "Mismatch", f"Substituting {lhs} gives a nonzero residual at {var} = {point} ({value})."
    for (order, point), expected in conditions.items():
        if counterexample(values[order].subs(X, point) - expected):
            label = fn + "'" * order
            return "Mismatch", f"The proposed {lhs} does not satisfy {label}({point}) = {str(expected)[:80]}."
    detail = (f"The stated derivative of {lhs} matches." if derivative
              else f"The residual for {lhs} simplifies to zero.")
    if conditions:
        count = len(conditions)
        detail += " One point condition matched." if count == 1 else f" {count} point conditions matched."
    return "Verified", detail


if __name__ == "__main__":
    try:
        status, detail = check(*json.load(sys.stdin))
    except Unsupported:
        status, detail = "Unchecked", "Could not isolate a supported real equation and explicit solution."
    print(json.dumps(dict(status=status, detail=detail)))
