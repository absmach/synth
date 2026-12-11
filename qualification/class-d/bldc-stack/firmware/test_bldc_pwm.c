/* SPDX-License-Identifier: Apache-2.0 */
/* Host test: gcc -Wall -Wextra -o /tmp/t test_bldc_pwm.c bldc_pwm.c && /tmp/t */
#include <stdio.h>
#include "bldc_pwm.h"

static int fails;
#define CHECK(c) do { if (!(c)) { printf("FAIL %s:%d %s\n", __FILE__, __LINE__, #c); fails++; } } while (0)

int main(void)
{
    bldc_tim1_t t = {0};
    bldc_pwm_init(&t);

    /* DTG 45 x 15.625 ns = 703.125 ns */
    CHECK((t.BDTR & 0xFFu) == 45u);
    CHECK(45.0 * 1e9 / BLDC_TIMER_HZ > 700.0 && 45.0 * 1e9 / BLDC_TIMER_HZ < 706.0);
    CHECK(BLDC_ARR == 1600u);
    CHECK((t.BDTR & (1u << 12)) != 0u);   /* BKE */
    CHECK((t.BDTR & (1u << 13)) == 0u);   /* BKP = 0, active low */
    CHECK((t.BDTR & (1u << 14)) == 0u);   /* AOE = 0, break latches */
    CHECK((t.BDTR & (1u << 15)) == 0u);   /* MOE off until enable */
    CHECK((t.CCER & 0x0555u) == 0x0555u); /* CH1-3 and CH1N-3N on */

    bldc_pwm_set(&t, 1000u, 500u, 0u);
    CHECK(t.CCR1 == 950u * 1600u / 1000u); /* clamped */
    CHECK(t.CCR2 == 800u);
    CHECK(t.CCR3 == 0u);

    CHECK(!bldc_pwm_enable(&t, false));    /* FAULT_N low: refused */
    CHECK((t.BDTR & (1u << 15)) == 0u);
    CHECK(bldc_pwm_enable(&t, true));
    CHECK((t.BDTR & (1u << 15)) != 0u);

    t.SR = 1u << 7;                        /* break flag */
    CHECK(bldc_pwm_break_isr(&t));
    CHECK(!bldc_pwm_break_isr(&t));        /* cleared */

    printf(fails ? "%d failure(s)\n" : "all checks passed\n", fails);
    return fails != 0;
}
