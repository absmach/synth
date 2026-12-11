/* SPDX-License-Identifier: Apache-2.0 */
/*
 * SYN-408 BLDC stack: TIM1 gate-drive setup for the STM32G030K8 control board.
 *
 * Pins (DS12991 Rev 6, alternate function table): PA8/PA9/PA10 = TIM1_CH1/2/3
 * (AF2, high sides), PA7/PB0/PB1 = TIM1_CH1N/2N/3N (AF1, low sides),
 * PA6 = TIM1_BKIN (AF1, FAULT_N), PB9 = GATE_EN (GPIO output).
 *
 * The IR2101 has no interlock and no dead time, so every guarantee here comes
 * from TIM1: BDTR.DTG inserts the dead time and BKIN forces the outputs low.
 */
#ifndef BLDC_PWM_H
#define BLDC_PWM_H

#include <stdbool.h>
#include <stdint.h>

#define BLDC_TIMER_HZ 64000000u /* TIM1 kernel clock, CKD = 0 so tDTS = 15.625 ns */
#define BLDC_PWM_HZ 20000u      /* centre-aligned carrier */
#define BLDC_ARR (BLDC_TIMER_HZ / (2u * BLDC_PWM_HZ)) /* 1600 */

/* BDTR.DTG: dead time = DTG x tDTS for DTG < 128. 45 x 15.625 ns = 703 ns,
 * which clears the worst-corner overlap found in the ngspice gate model
 * (see power/power.synth, GATE DRIVE notes). */
#define BLDC_DTG 45u

/* Highest duty the firmware commands. It keeps 5 % of every period (2.5 us)
 * with the low side on, so the bootstrap capacitor is topped up each cycle.
 * The 2.5 us figure is an assumption to confirm on the bench. */
#define BLDC_DUTY_MAX_PERMILLE 950u

typedef struct {
    volatile uint32_t CR1, CR2, SMCR, DIER, SR, EGR, CCMR1, CCMR2, CCER;
    volatile uint32_t CNT, PSC, ARR, RCR, CCR1, CCR2, CCR3, CCR4, BDTR;
} bldc_tim1_t;

/* Configure TIM1 for six complementary outputs with dead time and a latched
 * hardware break. Outputs stay off (MOE = 0) until bldc_pwm_enable(). */
void bldc_pwm_init(bldc_tim1_t *tim);

/* Set the three phase duties (0..1000 per mille, clamped to the maximum). */
void bldc_pwm_set(bldc_tim1_t *tim, uint16_t u, uint16_t v, uint16_t w);

/* Re-arm the outputs. Refused (returns false) while FAULT_N is still low, so
 * the break the comparator raised cannot be cleared by firmware alone. */
bool bldc_pwm_enable(bldc_tim1_t *tim, bool fault_n_high);

/* Break interrupt body: records the fault and returns true if one was latched.
 * AOE is 0, so TIM1 keeps MOE low after the break until bldc_pwm_enable(). */
bool bldc_pwm_break_isr(bldc_tim1_t *tim);

#endif
