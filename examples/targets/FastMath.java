public class FastMath {
    public static int gcd(int a, int b) {
        while (b != 0) {
            int t = a % b;
            a = b;
            b = t;
        }
        return a;
    }

    public static int fib(int n) {
        if (n <= 1) return n;
        int a = 0;
        int b = 1;
        for (int i = 2; i <= n; i++) {
            int next = a + b;
            a = b;
            b = next;
        }
        return b;
    }

    public static float fma3(float a, float b, float c) {
        return a * b + c;
    }

    public static int allocBad(int n) {
        Object o = new Object();
        return o == null ? 0 : n;
    }
}
