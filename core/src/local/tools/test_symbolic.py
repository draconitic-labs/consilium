"""Run with the private SymPy installation on PYTHONPATH, outside the desktop."""
import unittest

from symbolic import Unsupported, check

ROOTS = r"\(\varphi=\frac{1+\sqrt5}{2}, \psi=\frac{1-\sqrt5}{2}\)"
ODE = r"\[ y''=y'+y,\quad y(0)=0,\quad "
BOUNDARY = ODE + r"y(1)=1 \]"
INITIAL = ODE + r"y'(0)=1 \]"
POWERS = r"\[\boxed{y(t)=\frac{\varphi^t-\psi^t}{\sqrt5}}\]"
MODES = r"\[y(t)=\frac{e^{\varphi t}-e^{\psi t}}"
GENERATOR = MODES + r"{\sqrt5}\]"
NORMALIZED = MODES + r"{e^\varphi-e^\psi}\]"


class SymbolicChecks(unittest.TestCase):
    def test_continuous_modes_and_integer_powers(self):
        draft = ROOTS + BOUNDARY + POWERS
        status, detail = check("", draft)
        self.assertEqual(status, "Mismatch")
        self.assertIn("t = 1/2", detail)
        for revision in [ROOTS + INITIAL + GENERATOR, ROOTS + BOUNDARY + NORMALIZED]:
            status, detail = check("", revision, draft)
            self.assertEqual(status, "Verified")
            self.assertIn("2", detail)

    def test_user_conditions_take_precedence(self):
        status, detail = check(BOUNDARY, ROOTS + INITIAL + GENERATOR, ROOTS + POWERS)
        self.assertEqual(status, "Mismatch")
        self.assertIn("y(1)", detail)
        self.assertEqual(check(INITIAL, ROOTS + GENERATOR)[0], "Verified")

    def test_solution_and_derivative_examples(self):
        for question, answer in [
            ("Solve y'=y, y(0)=1", "y=e^x"),
            ("Solve y'=2y, y(0)=1", "y(x)=e^(2x)"),
            (r"\(\frac{d^2y}{dt^2}=-y,\ y(0)=0\)", "y(t)=sin(t)"),
            ("y″+y=0, y(0)=1, y′(0)=0", "y(t)=cos(t)"),
            ("Given f(x)=x^3", "f'(x)=3x^2"),
            ("", r"\[f(x)=\frac{x^2}{2},\quad f'(x)=x\]"),
            ("", "f(x)=cos(x), f'(x)=-sin(x)"),
            ("", "y(t)=exp(t), y'(t)=exp(t)"),
        ]:
            with self.subTest(answer=answer):
                self.assertEqual(check(question, answer)[0], "Verified")

    def test_residual_or_point_contradictions(self):
        for question, answer in [
            ("y'=2y", "y(t)=2^t"),
            ("y''+y=0, y(0)=0", "y(t)=cos(t)"),
            ("y''+y=0, y'(0)=1", "y(t)=-sin(t)"),
            ("", "f(x)=x^3, f'(x)=2x"),
            ("Given f(x)=sin(x)", "f'(x)=-cos(x)"),
        ]:
            with self.subTest(answer=answer):
                self.assertEqual(check(question, answer)[0], "Mismatch")

    def test_inconclusive_cases_do_not_trigger_corrections(self):
        for question, answer in [
            ("y'=y", "~~~\ny(x)=x\n~~~"),
            ("y'=y", "y(x)=open('path')"),
            ("y'=y", "y(x)=x/x"),
            ("y'=y", "y(x)=x^1000000"),
            ("y'=y", "y(x)=" + "x+" * 80 + "x"),
            ("y'=y", "y(x)=x, f(x)=x"),
            ("y'=y, y(1/2)=3", "y(t)=e^t"),
            ("y'=y, y(0)=1, y(0)=2", "y(t)=e^t"),
            ("y'=y, y(0)=a", "y(x)=e^x"),
            ("y'=y", "y(x)=sin 2x"),
            ("y'=y", "y(x)=(-2)^x-(-2)^x"),
            ("Complex solution of y'=y", "y(t)=(-2)^t"),
            ("", "f(x)=0, f'(x)=x*(x-1)*(x+1)*(x-2)"),
            ("", "y''=y, y'=y, y(t)=e^t"),
        ]:
            with self.subTest(answer=answer), self.assertRaises(Unsupported):
                check(question, answer)

    def test_do_not_swap_the_problem_during_revision(self):
        for original, revision in [
            ("y'=2y, y(t)=2^t", "y'=y, y(t)=e^t"),
            ("f(x)=x^2, f'(x)=x", "f(x)=x, f'(x)=1"),
            ("y'=2y, y(t)=2^t", "f(x)=x, f'(x)=1"),
            (ROOTS + BOUNDARY + POWERS, "y''=y'+y, y(t)=0"),
        ]:
            with self.subTest(revision=revision), self.assertRaises(Unsupported):
                check("", revision, original)


if __name__ == "__main__":
    unittest.main()
