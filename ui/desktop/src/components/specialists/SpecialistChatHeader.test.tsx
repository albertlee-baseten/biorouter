import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { SpecialistChatHeader, specialistBindingOf } from './SpecialistChatHeader';

describe('specialistBindingOf', () => {
  it('reads the binding the daemon writes', () => {
    expect(
      specialistBindingOf({
        'specialist.v1': {
          specialist_id: 'sp-1',
          version: 2,
          name: 'Variant triage',
          model_ref: 'specialist:sp-1@v2',
          examples: 4,
          instructions: 'You are …',
        },
      })
    ).toEqual({
      specialist_id: 'sp-1',
      version: 2,
      name: 'Variant triage',
      model_ref: 'specialist:sp-1@v2',
      examples: 4,
    });
  });

  it('is null for an ordinary chat or a malformed entry', () => {
    expect(specialistBindingOf(undefined)).toBeNull();
    expect(specialistBindingOf({})).toBeNull();
    expect(specialistBindingOf({ 'specialist.v1': { name: 'x' } })).toBeNull();
    expect(specialistBindingOf({ 'specialist.v1': 'nope' })).toBeNull();
  });
});

describe('SpecialistChatHeader', () => {
  it('names the specialist and its version', () => {
    render(
      <SpecialistChatHeader
        binding={{
          specialist_id: 'sp-1',
          version: 2,
          name: 'Variant triage',
          model_ref: 'specialist:sp-1@v2',
          examples: 4,
        }}
      />
    );
    const header = screen.getByTestId('specialist-chat-header');
    expect(header).toHaveTextContent('Specialist');
    expect(header).toHaveTextContent('Variant triage');
    expect(header).toHaveTextContent('v2');
    expect(screen.getByRole('button', { name: 'About this specialist chat' })).toBeInTheDocument();
  });
});
