/* SPDX-License-Identifier: Apache-2.0 */
#include "bldc_pwm.h"

/* TIM1 register bits (RM0454). */
#define CR1_CMS_CENTRE3 (3u << 5)
#define CR1_ARPE (1u << 7)
#define CCMR_PWM1_PRELOAD 0x68u /* OCxM = PWM mode 1 (110), OCxPE */
#define CCER_CCxE_CCxNE(n) ((1u << (4u * (n))) | (1u << (4u * (n) + 2u)))
#define BDTR_BKE (1u << 12)
#define BDTR_BKP (1u << 13) /* 0 = break input active low */
#define BDTR_AOE (1u << 14)
#define BDTR_MOE (1u << 15)
#define BDTR_OSSR (1u << 11)
#define BDTR_OSSI (1u << 10)
#define SR_BIF (1u << 7)
#define DIER_BIE (1u << 7)
#define EGR_UG (1u << 0)

void bldc_pwm_init(bldc_tim1_t *tim)
{
    tim->PSC = 0;
    tim->ARR = BLDC_ARR;
    tim->CR1 = CR1_CMS_CENTRE3 | CR1_ARPE;
    tim->CCMR1 = (CCMR_PWM1_PRELOAD << 0) | (CCMR_PWM1_PRELOAD << 8);
    tim->CCMR2 = CCMR_PWM1_PRELOAD << 0;
    tim->CCR1 = tim->CCR2 = tim->CCR3 = 0;
    tim->CCER = CCER_CCxE_CCxNE(0) | CCER_CCxE_CCxNE(1) | CCER_CCxE_CCxNE(2);
    /* BKE on, BKP = 0 (FAULT_N is active low), AOE = 0 so the break latches,
     * OSSI/OSSR = 1 so the idle outputs are driven, MOE = 0 until enable. */
    tim->BDTR = BLDC_DTG | BDTR_OSSI | BDTR_OSSR | BDTR_BKE;
    tim->DIER = DIER_BIE;
    tim->EGR = EGR_UG;
    tim->CR1 |= 1u; /* CEN */
}

void bldc_pwm_set(bldc_tim1_t *tim, uint16_t u, uint16_t v, uint16_t w)
{
    uint32_t d[3] = {u, v, w};
    for (int i = 0; i < 3; i++) {
        if (d[i] > BLDC_DUTY_MAX_PERMILLE) {
            d[i] = BLDC_DUTY_MAX_PERMILLE;
        }
    }
    tim->CCR1 = d[0] * BLDC_ARR / 1000u;
    tim->CCR2 = d[1] * BLDC_ARR / 1000u;
    tim->CCR3 = d[2] * BLDC_ARR / 1000u;
}

bool bldc_pwm_enable(bldc_tim1_t *tim, bool fault_n_high)
{
    if (!fault_n_high) {
        return false;
    }
    tim->SR &= ~SR_BIF;
    tim->BDTR |= BDTR_MOE;
    return true;
}

bool bldc_pwm_break_isr(bldc_tim1_t *tim)
{
    if ((tim->SR & SR_BIF) == 0u) {
        return false;
    }
    tim->SR &= ~SR_BIF;
    return true;
}
