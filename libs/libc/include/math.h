/* Mathematics (C11 7.12). Errors are reported in errno (math_errhandling
 * is MATH_ERRNO). The long double functions compute in double. */
#ifndef _MATH_H
#define _MATH_H
#include <_ochre.h>
_OCHRE_BEGIN
typedef float float_t;
typedef double double_t;
#define HUGE_VAL (__builtin_huge_val())
#define HUGE_VALF (__builtin_huge_valf())
#define HUGE_VALL (__builtin_huge_vall())
#define INFINITY (__builtin_inff())
#define NAN (__builtin_nanf(""))
#define FP_NAN 0
#define FP_INFINITE 1
#define FP_ZERO 2
#define FP_SUBNORMAL 3
#define FP_NORMAL 4
#define FP_ILOGB0 (-2147483647 - 1)
#define FP_ILOGBNAN (-2147483647 - 1)
#define MATH_ERRNO 1
#define MATH_ERREXCEPT 2
#define math_errhandling MATH_ERRNO
#define fpclassify(x) __builtin_fpclassify(FP_NAN, FP_INFINITE, FP_NORMAL, FP_SUBNORMAL, FP_ZERO, x)
#define isfinite(x) __builtin_isfinite(x)
#define isinf(x) __builtin_isinf_sign(x)
#define isnan(x) __builtin_isnan(x)
#define isnormal(x) __builtin_isnormal(x)
#define signbit(x) __builtin_signbit(x)
#define isgreater(x, y) __builtin_isgreater(x, y)
#define isgreaterequal(x, y) __builtin_isgreaterequal(x, y)
#define isless(x, y) __builtin_isless(x, y)
#define islessequal(x, y) __builtin_islessequal(x, y)
#define islessgreater(x, y) __builtin_islessgreater(x, y)
#define isunordered(x, y) __builtin_isunordered(x, y)
#define M_E 2.7182818284590452354
#define M_LOG2E 1.4426950408889634074
#define M_LOG10E 0.43429448190325182765
#define M_LN2 0.69314718055994530942
#define M_LN10 2.30258509299404568402
#define M_PI 3.14159265358979323846
#define M_PI_2 1.57079632679489661923
#define M_PI_4 0.78539816339744830962
#define M_1_PI 0.31830988618379067154
#define M_2_PI 0.63661977236758134308
#define M_2_SQRTPI 1.12837916709551257390
#define M_SQRT2 1.41421356237309504880
#define M_SQRT1_2 0.70710678118654752440

double acos(double x);
float acosf(float x);
static inline long double acosl(long double x) { return acos((double)x); }
double asin(double x);
float asinf(float x);
static inline long double asinl(long double x) { return asin((double)x); }
double atan(double x);
float atanf(float x);
static inline long double atanl(long double x) { return atan((double)x); }
double cos(double x);
float cosf(float x);
static inline long double cosl(long double x) { return cos((double)x); }
double sin(double x);
float sinf(float x);
static inline long double sinl(long double x) { return sin((double)x); }
double tan(double x);
float tanf(float x);
static inline long double tanl(long double x) { return tan((double)x); }
double acosh(double x);
float acoshf(float x);
static inline long double acoshl(long double x) { return acosh((double)x); }
double asinh(double x);
float asinhf(float x);
static inline long double asinhl(long double x) { return asinh((double)x); }
double atanh(double x);
float atanhf(float x);
static inline long double atanhl(long double x) { return atanh((double)x); }
double cosh(double x);
float coshf(float x);
static inline long double coshl(long double x) { return cosh((double)x); }
double sinh(double x);
float sinhf(float x);
static inline long double sinhl(long double x) { return sinh((double)x); }
double tanh(double x);
float tanhf(float x);
static inline long double tanhl(long double x) { return tanh((double)x); }
double exp(double x);
float expf(float x);
static inline long double expl(long double x) { return exp((double)x); }
double exp2(double x);
float exp2f(float x);
static inline long double exp2l(long double x) { return exp2((double)x); }
double expm1(double x);
float expm1f(float x);
static inline long double expm1l(long double x) { return expm1((double)x); }
double log(double x);
float logf(float x);
static inline long double logl(long double x) { return log((double)x); }
double log10(double x);
float log10f(float x);
static inline long double log10l(long double x) { return log10((double)x); }
double log1p(double x);
float log1pf(float x);
static inline long double log1pl(long double x) { return log1p((double)x); }
double log2(double x);
float log2f(float x);
static inline long double log2l(long double x) { return log2((double)x); }
double logb(double x);
float logbf(float x);
static inline long double logbl(long double x) { return logb((double)x); }
double cbrt(double x);
float cbrtf(float x);
static inline long double cbrtl(long double x) { return cbrt((double)x); }
double fabs(double x);
float fabsf(float x);
static inline long double fabsl(long double x) { return fabs((double)x); }
double sqrt(double x);
float sqrtf(float x);
static inline long double sqrtl(long double x) { return sqrt((double)x); }
double erf(double x);
float erff(float x);
static inline long double erfl(long double x) { return erf((double)x); }
double erfc(double x);
float erfcf(float x);
static inline long double erfcl(long double x) { return erfc((double)x); }
double lgamma(double x);
float lgammaf(float x);
static inline long double lgammal(long double x) { return lgamma((double)x); }
double tgamma(double x);
float tgammaf(float x);
static inline long double tgammal(long double x) { return tgamma((double)x); }
double ceil(double x);
float ceilf(float x);
static inline long double ceill(long double x) { return ceil((double)x); }
double floor(double x);
float floorf(float x);
static inline long double floorl(long double x) { return floor((double)x); }
double nearbyint(double x);
float nearbyintf(float x);
static inline long double nearbyintl(long double x) { return nearbyint((double)x); }
double rint(double x);
float rintf(float x);
static inline long double rintl(long double x) { return rint((double)x); }
double round(double x);
float roundf(float x);
static inline long double roundl(long double x) { return round((double)x); }
double trunc(double x);
float truncf(float x);
static inline long double truncl(long double x) { return trunc((double)x); }
double exp10(double x);
float exp10f(float x);
static inline long double exp10l(long double x) { return exp10((double)x); }
double atan2(double x, double y);
float atan2f(float x, float y);
static inline long double atan2l(long double x, long double y) { return atan2((double)x, (double)y); }
double pow(double x, double y);
float powf(float x, float y);
static inline long double powl(long double x, long double y) { return pow((double)x, (double)y); }
double hypot(double x, double y);
float hypotf(float x, float y);
static inline long double hypotl(long double x, long double y) { return hypot((double)x, (double)y); }
double fmod(double x, double y);
float fmodf(float x, float y);
static inline long double fmodl(long double x, long double y) { return fmod((double)x, (double)y); }
double remainder(double x, double y);
float remainderf(float x, float y);
static inline long double remainderl(long double x, long double y) { return remainder((double)x, (double)y); }
double copysign(double x, double y);
float copysignf(float x, float y);
static inline long double copysignl(long double x, long double y) { return copysign((double)x, (double)y); }
double fdim(double x, double y);
float fdimf(float x, float y);
static inline long double fdiml(long double x, long double y) { return fdim((double)x, (double)y); }
double fmax(double x, double y);
float fmaxf(float x, float y);
static inline long double fmaxl(long double x, long double y) { return fmax((double)x, (double)y); }
double fmin(double x, double y);
float fminf(float x, float y);
static inline long double fminl(long double x, long double y) { return fmin((double)x, (double)y); }
double nextafter(double x, double y);
float nextafterf(float x, float y);
static inline long double nextafterl(long double x, long double y) { return nextafter((double)x, (double)y); }

double fma(double x, double y, double z);
float fmaf(float x, float y, float z);
static inline long double fmal(long double x, long double y, long double z) { return fma((double)x, (double)y, (double)z); }
double frexp(double x, int *e);
float frexpf(float x, int *e);
static inline long double frexpl(long double x, int *e) { return frexp((double)x, e); }
double ldexp(double x, int n);
float ldexpf(float x, int n);
static inline long double ldexpl(long double x, int n) { return ldexp((double)x, n); }
double scalbn(double x, int n);
float scalbnf(float x, int n);
static inline long double scalbnl(long double x, int n) { return scalbn((double)x, n); }
double scalbln(double x, long n);
double modf(double x, double *ip);
float modff(float x, float *ip);
static inline long double modfl(long double x, long double *ip) { double i; double f = modf((double)x, &i); *ip = i; return f; }
double remquo(double x, double y, int *q);
int ilogb(double x);
int ilogbf(float x);
long lrint(double x);
long long llrint(double x);
long lround(double x);
long long llround(double x);
long lrintf(float x);
long lroundf(float x);
double nan(const char *tag);
float nanf(const char *tag);
static inline long double nanl(const char *tag) { return nan(tag); }
static inline double nexttoward(double x, long double y) { return nextafter(x, (double)y); }
extern int signgam;
double lgamma_r(double x, int *sign);
_OCHRE_END
#endif
