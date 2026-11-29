extern void link_error(void);

static const int values[3] = { 4, 5, 6 };

void check_const_sum(void)
{
    int sum = 0;
    for (int j = 0; j < 3; j++)
        sum += values[j];
    if (sum != 15)
        link_error();
}

int mixed_sum(int a[3])
{
    int sum = 0;
    for (int j = 0; j < 3; j++)
        sum += a[j] + values[j];
    return sum;
}

static int changing[3] = { 1, 2, 3 };

int changed_sum(void)
{
    int sum = 0;
    for (int j = 0; j < 3; j++) {
        changing[j] += 4;
        sum += changing[j];
    }
    return sum;
}

static const int stable[3] = { 1, 2, 3 };
static volatile int zero;

int self_write_iv_sum(void)
{
    int sum = 0;
    for (int j = 0; j < 3; j++) {
        sum += stable[j];
        j = j + zero;
    }
    return sum;
}

static const int break_values[3] = { 10, 20, 30 };

int break_sum(int stop)
{
    int sum = 0;
    for (int j = 0; j < 3; j++) {
        if (j == stop)
            break;
        sum += break_values[j];
    }
    return sum;
}

int shadow_sum(int values[3])
{
    int sum = 0;
    for (int j = 0; j < 3; j++)
        sum += values[j];
    return sum;
}

int main(void)
{
    int a[3] = { 1, 2, 3 };
    check_const_sum();
    if (mixed_sum(a) != 21)
        return 1;
    if (changed_sum() != 18)
        return 2;
    if (self_write_iv_sum() != 6)
        return 3;
    if (break_sum(1) != 10)
        return 4;
    if (shadow_sum(a) != 6)
        return 5;
    return 0;
}
