#ifndef _DCC_STDIO_H
#define _DCC_STDIO_H

#include <stddef.h>
#include <stdint.h>

/* File types */
typedef struct { int handle; } FILE;

/* EOF */
#define EOF (-1)

/* Character I/O */
int putc(int c, FILE *stream);
int putchar(int c);
int getc(FILE *stream);
int getchar(void);
int ungetc(int c, FILE *stream);

/* Formatted I/O */
int printf(const char *format, ...);
int scanf(const char *format, ...);
int sprintf(char *str, const char *format, ...);
int sprintf(char *str, const char *format, ...);

/* String conversion */
int abs(int n);

/* Exit */
void exit(int status);

/* Debug */
void perror(const char *s);

#endif
