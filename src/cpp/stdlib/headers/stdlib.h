#ifndef _DCC_STDLIB_H
#define _DCC_STDLIB_H

#include <stddef.h>
#include <stdint.h>

/* Standard types from stddef.h and stdint.h */
typedef struct { int handle; } FILE;

/* Division types */
typedef struct { int quot; int rem; } div_t;
typedef struct { long long int quot; long long int rem; } lldiv_t;

/* Standard library functions */
void *malloc(size_t size);
void *calloc(size_t nmemb, size_t size);
void *realloc(void *ptr, size_t size);
void free(void *ptr);

/* Conversion functions */
int abs(int n);
long int labs(long int n);
long long int llabs(long long int n);
div_t div(int numer, int denom);
lldiv_t lldiv(long long int numer, long long int denom);

/* Memory control */
void *malloc(size_t size);
void free(void *ptr);

/* Pseudo-random numbers */
int rand(void);
void srand(unsigned int seed);

/* Search and sort */
void *bsearch(const void *key, const void *base, size_t nmemb, size_t size, int (*compar)(const void *, const void *));
void qsort(void *base, size_t nmemb, size_t size, int (*compar)(const void *, const void *));

#endif
