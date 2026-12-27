#include "geometry.h"

namespace geo //@ namespace geo
{
static const double kPi = 3.14159; //@ constant kPi
static int g_frame_count = 0; //@ variable g_frame_count
int Shape::live_count_ = 0; //@ variable live_count_

namespace
{
struct Scratch //@ struct Scratch
{
    int uses; //@ field uses
};
} // namespace

static int ClampSides(int sides) //@ function ClampSides
{
    return sides > kDefaultSides ? kDefaultSides : sides; //! use kDefaultSides
}

inline double HalfOf(double v) { return v / 2; } //@ function HalfOf

Shape::Shape() //@ constructor Shape
{
    ++live_count_; //! use live_count_
}

Shape::~Shape() //@ destructor ~Shape
{
    --live_count_;
}

void Shape::Describe(std::string& out) const //@ methodbody Describe
{
    out += Name(); //! call Name
    ClampSides(3); //! call ClampSides
}

int Shape::LiveShapes() { return live_count_; } //@ methodbody LiveShapes

std::vector<VertexId> Shape::CollectVertices( //@ methodbody CollectVertices
    const Bounds& bounds, int limit) const
{
    Scratch scratch; //! use Scratch
    return {};
}

Scalar Circle::Area() const //@ methodbody Area
{
    return kPi * Square(radius_); //! call Square
}

void Circle::Scale(Scalar factor) //@ methodbody Scale
{
    radius_ *= HalfOf(factor); //! call HalfOf
}

bool Bounds::operator==(const Bounds& other) const //@ operator operator==
{
    return width == other.width;
}

Scalar TotalArea(const std::vector<Shape*>& shapes) //@ function TotalArea
{
    Scalar total = 0;
    for (Shape* shape : shapes)
        total += shape->Area(); //! call Area
    return total;
}
} // namespace geo
